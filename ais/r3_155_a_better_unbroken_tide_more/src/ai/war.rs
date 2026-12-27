//! The war without a pause. In the Feudal Age a band burns the camps of the nearest neighbour
//! outside his arrows; from the Castle Age on up to five hosts behind rams take one realm each,
//! and every company that is ready joins the one that needs it most. Whoever is trained near a
//! host walks straight to it. (Fights, bridges, scouts and search grew out of r2_024, r3_066 and
//! r3_113.)
use super::{Ai, Ask, Known, Turn, dangerous, gap, middle, near, toward, trains};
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

/// One marching army.
#[derive(Default)]
struct Host {
    front: BTreeSet<EntityId>,
    victim: Option<u64>,
    target: Option<EntityId>,
    /// When a building that keeps the victim alive was last known.
    heart: u64,
    /// The target, the best distance to it so far, and since when.
    anchor: Option<(EntityId, i64, u64)>,
    /// Until when it breaks any building close by.
    storm: u64,
    waiting: Option<u64>,
    hurry: u64,
    place: Option<TileCoord>,
    spot: usize,
    best: i64,
    since: u64,
    mood: &'static str,
    /// Until when the whole host walks home and refuses reinforcements.
    rally: u64,
    /// Strength at the previous measure, and when it was taken.
    measure: (f64, u64),
}

#[derive(Default)]
pub struct War {
    hosts: [Host; HOSTS],
    launches: u32,
    /// Feudal bands sent out: each lost one makes the next one larger.
    bands: u32,
    retreat_until: u64,
    /// Realms that beat or stopped a host: until when another victim is preferred.
    feared: BTreeMap<u64, u64>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    /// The rider who looks for enemies; never part of the army.
    pub spy: Option<EntityId>,
    /// Our people has no rams at all.
    pub ramless: bool,
    scout_goal: Option<(TileCoord, u64)>,
    pub no_auto: bool,
    circled: usize,
    /// Soldiers who look for the last enemies one by one, with goal and patience.
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    trail: Option<(TileCoord, u64)>,
    /// Enemy Villagers seen lately: whose, where and when.
    prey: BTreeMap<EntityId, (u64, TileCoord, u64)>,
    /// Enemy soldiers seen lately: whose, when, worth, kind.
    foes: BTreeMap<EntityId, (u64, u64, f64, UnitKind)>,
    riders: BTreeMap<EntityId, u64>,
    /// The last raid on a town: how strong, where, when.
    alarm: Option<(f64, TileCoord, u64)>,
    profiles: BTreeMap<u16, Profile>,
    looking: usize,
    /// Where the walk to unseen country ended, and that country: places for bridges.
    shores: Vec<(TileCoord, TileCoord)>,
}

impl War {
    pub fn describe(&self) -> String {
        let hosts: Vec<String> = self
            .hosts
            .iter()
            .filter(|h| !h.front.is_empty())
            .map(|h| {
                format!("host {} at {:?} victim {:?} {}", h.front.len(), h.place, h.victim, h.mood)
            })
            .collect();
        format!(
            "bands {} launches {} seekers {} | {} |",
            self.bands,
            self.launches,
            self.seekers.len(),
            hosts.join(" | ")
        )
    }

    /// How strong the raid on our land is right now.
    pub fn alarm_now(&self, now: u64, hz: u64) -> f64 {
        self.alarm.filter(|(_, _, at)| now < at + 20 * hz).map_or(0.0, |a| a.0)
    }

    /// Where the biggest host of at least `size` men stands.
    pub fn spearhead(&self, size: usize) -> Option<TileCoord> {
        self.hosts
            .iter()
            .filter(|h| h.front.len() >= size && h.victim.is_some())
            .max_by_key(|h| h.front.len())
            .and_then(|h| h.place)
    }
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

/// Where an enemy may live: opposite home first, then round the map, then everywhere.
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
            let rider = rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5;
            // A Knight rides down more men than his price says; a ram fights nobody.
            let edge = if kind==UnitKind::Champion {1.65}
            else if kind==UnitKind::TwoHandedSwordsman {1.37}
            else if kind==UnitKind::LongSwordsman {1.1}
            else if p.line==UnitKind::Spearman {0.64}
            else if p.siege {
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

    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let rider = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let mut soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military() || u.kind() == rider)
            .collect();
        soldiers.retain(|u| !self.profile(u.kind()).naval);
        if world.seconds() < 60 && self.war.spy.is_none() {
            self.war.spy = soldiers.iter().find(|u| u.kind() == rider).map(Unit::id);
        }
        let mut spy = soldiers.iter().find(|u| Some(u.id()) == self.war.spy).copied();
        if spy.is_none() && soldiers.len() >= 12 && self.known.len() < 60 {
            // One soldier takes the dead Scout's place.
            spy = soldiers.iter().find(|u| !self.profile(u.kind()).siege).copied();
            self.war.spy = spy.map(|u| u.id());
        }
        soldiers.retain(|u| Some(u.id()) != self.war.spy && u.kind() != UnitKind::Scout);
        let mut enemies = world.visible_enemies();
        enemies.retain(|e| !self.profile(e.kind()).naval);
        self.watch(turn, &soldiers, &enemies);
        if let Some(spy) = spy {
            self.scout(turn, home, spy);
        }

        let seeker = self.seek(turn, home, &soldiers, &enemies);
        soldiers.retain(|u| !self.war.seekers.contains_key(&u.id()));
        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.sent.retain(|id, _| alive.contains(id));
        self.war.feared.retain(|_, until| *until > turn.now);
        let mut fronts: [Vec<Unit>; HOSTS] = Default::default();
        for (host, front) in self.war.hosts.iter_mut().zip(fronts.iter_mut()) {
            host.front.retain(|id| alive.contains(id));
            front.extend(soldiers.iter().filter(|u| host.front.contains(&u.id())));
        }
        let mut reserve: Vec<Unit> = soldiers
            .iter()
            .filter(|u| !self.war.hosts.iter().any(|h| h.front.contains(&u.id())))
            .copied()
            .collect();

        let (base,danger)=self.intercept(turn,home,&soldiers,&mut reserve,&mut fronts,&enemies);
        let quiet = danger < 3.0;
        // --- Whoever was trained nearer to a host than to the town walks straight to it.
        if quiet && turn.now >= self.war.retreat_until {
            let places: Vec<(usize, TileCoord)> = (0..HOSTS)
                .filter(|i| fronts[*i].len() >= 6 && self.war.hosts[*i].rally <= turn.now)
                .filter_map(|i| self.war.hosts[i].place.map(|p| (i, p)))
                .collect();
            for u in &reserve {
                let best = places.iter().min_by_key(|(_, p)| distance_squared(*p, u.tile()));
                if let Some((i, p)) = best
                    && gap(*p, u.tile()) < 0.8 * gap(base, u.tile())
                    && near(*p, u.tile(), 90)
                {
                    self.war.hosts[*i].front.insert(u.id());
                }
            }
            reserve.retain(|u| !self.war.hosts.iter().any(|h| h.front.contains(&u.id())));
        }
        let mut present: Vec<Unit> =
            reserve.iter().filter(|u| near(u.tile(), base, 55)).copied().collect();
        // Those at the end of the list march: the rams always, the guard stays.
        present.sort_by_key(|u| (self.profile(u.kind()).siege, u.id()));
        let mut rams = 0;
        for u in &present {
            rams += usize::from(self.profile(u.kind()).siege);
        }
        let guard = self.worth(&present);
        // --- Launch and reinforce, each host on its own victim.
        let age = world.economy().map(|e| e.age());
        let advanced = matches!(age, Some(Age::Castle | Age::Imperial));
        let ready = turn.now >= self.war.retreat_until && quiet;
        let marching: Vec<usize> = (0..HOSTS).filter(|i| !fronts[*i].is_empty()).collect();
        let taken: Vec<u64> = marching.iter().filter_map(|i| self.war.hosts[*i].victim).collect();
        if marching.is_empty() {
            if ready && !advanced {
                self.send_band(turn, base, home, &present, guard);
            }
            let need = 30.0 + 11.0 * f64::from(self.war.launches.min(6));
            let late = world.seconds() > 3300 && guard > 60.0;
            // Without rams a host only feeds the arrows of the first Town Center it meets.
            let armed = rams >= 2 || self.war.ramless || guard > need * 2.2;
            if advanced && ready && armed && (guard > need || late) {
                let victim = self.next_victim(turn, base, home, &[]);
                let foe = victim.map_or(0.0, |v| self.foe_strength(Some(v)));
                if guard > 1.35 * foe {
                    let stay = (present.len() / 3).clamp(10, 125);
                    self.launch(turn, 0, victim, &present, stay);
                }
            }
        } else if let Some(free) = (0..HOSTS).find(|i| fronts[*i].is_empty())
            && ready
            && advanced
            && guard > 90.0
            && rams >= 2
            && marching.iter().all(|i| fronts[*i].len() >= 140)
            && let Some(victim) = self.next_victim(turn, base, home, &taken)
            && !taken.contains(&victim)
        {
            let stay = (present.len() / 3).clamp(10, 125);
            self.launch(turn, free, Some(victim), &present, stay);
        } else if ready {
            // No pause: every full company follows.
            let stay = if advanced { (soldiers.len() / 4).clamp(10, 125) } else { 4 };
            // Rams go with half a company: the host outside the walls waits for them.
            let company = match (advanced, rams) {
                (false, _) => 6,
                (true, 2..) => 10,
                _ => 18,
            };
            let weak = marching
                .iter()
                .filter(|i| self.war.hosts[**i].rally <= turn.now)
                .min_by_key(|i| fronts[**i].len());
            if present.len() >= stay + company
                && let Some(weak) = weak
            {
                self.war.hosts[*weak].front.extend(present.iter().skip(stay).map(|u| u.id()));
            }
        }
        if ready {
            self.split(turn, home, &mut fronts, &marching, &taken);
        }
        for i in 0..HOSTS {
            if !fronts[i].is_empty() {
                let mut host = std::mem::take(&mut self.war.hosts[i]);
                let others: Vec<u64> = self.war.hosts.iter().filter_map(|h| h.victim).collect();
                let place =
                    self.campaign(turn, home, &mut host, &others, &fronts[i], &enemies, advanced);
                host.place = if host.front.is_empty() { None } else { Some(place) };
                self.war.hosts[i] = host;
            }
        }
        self.look(turn, home, seeker, spy.map(|u| u.tile()), danger > 0.0);
    }

    /// The Feudal band: ten men against the camps of a neighbour who still has few soldiers. They
    /// cost him more hands than they cost us, and he pays guards instead of his Castle Age.
    fn send_band(
        &mut self,
        turn: &Turn<'_>,
        base: TileCoord,
        home: TileCoord,
        present: &[Unit],
        guard: f64,
    ) {
        let need = 9.0 + 5.0 * f64::from(self.war.bands);
        let blades = turn.research.contains(&aoe_sdk::Tech::ManAtArms);
        if guard < need || self.war.bands >= 4 || !(blades || guard > 14.0) {
            return;
        }
        let Some(victim) = self.next_victim(turn, base, home, &[]) else { return };
        let far = self
            .known
            .values()
            .filter(|k| k.owner == victim)
            .map(|k| gap(k.center(), base))
            .fold(f64::MAX, f64::min);
        // Beyond two minutes of walking the band is missed at home and comes too late.
        if far > 130.0 || guard < 1.4 * self.foe_strength(Some(victim)) {
            return;
        }
        self.war.bands += 1;
        self.war.launches = self.war.launches.saturating_sub(1);
        self.launch(turn, 0, Some(victim), present, 3);
    }

    fn launch(
        &mut self,
        turn: &Turn<'_>,
        i: usize,
        victim: Option<u64>,
        units: &[Unit],
        stay: usize,
    ) {
        self.war.launches += 1;
        self.war.hosts[i] = Host {
            front: units.iter().skip(stay).map(|u| u.id()).collect(),
            victim,
            heart: turn.now,
            mood: "leaving",
            ..Host::default()
        };
        eprintln!(
            "{}s host {i} marches with {} at {victim:?}",
            turn.world.seconds(),
            units.len().saturating_sub(stay)
        );
    }

    /// One host of three hundred takes one town at a time while the last realms build new ones.
    fn split(
        &mut self,
        turn: &Turn<'_>,
        home: TileCoord,
        fronts: &mut [Vec<Unit>; HOSTS],
        marching: &[usize],
        taken: &[u64],
    ) {
        let Some(free) = (0..HOSTS).find(|i| self.war.hosts[*i].front.is_empty()) else { return };
        let Some(big) = marching.iter().copied().find(|i| fronts[*i].len() >= 290) else { return };
        let from = mean(&fronts[big]);
        let victim = self.next_victim(turn, from, home, taken);
        let other = victim.is_some_and(|v| !taken.contains(&v));
        let force = self.worth(&fronts[big]);
        if !(other || fronts[big].len() >= 320) || force * 0.45 <= self.foe_strength(None) {
            return;
        }
        // Every second man, so that both halves have rams.
        let rear: BTreeSet<EntityId> = fronts[big].iter().step_by(2).map(|u| u.id()).collect();
        eprintln!("{}s host {big} splits at {victim:?}", turn.world.seconds());
        self.war.hosts[big].front.retain(|id| !rear.contains(id));
        fronts[big].retain(|u| !rear.contains(&u.id()));
        self.war.hosts[free] =
            Host { front: rear, victim, heart: turn.now, mood: "split", ..Host::default() };
    }

    /// The reserve: together under the arrows against more, out in the fields against fewer.
    /// Whoever is far away walks home in every case.
    #[allow(clippy::too_many_arguments)]
    fn defend(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        reserve: &[Unit],
        raiders: &[Unit],
        alarm: Option<TileCoord>,
        guard: f64,
        danger: f64,
    ) {
        let world = turn.world;
        let within = |reach: i32| -> Vec<Unit> {
            raiders.iter().filter(|e| near(e.tile(), home, reach)).copied().collect()
        };
        let (engaged, at, fight) = if let Some(alarm) = alarm.filter(|_| danger > guard * 1.15) {
            (self.fight(turn, reserve, &within(11), 10), toward(home, alarm, 4), false)
        } else if let Some(alarm) = alarm.filter(|a| {
            // Whoever runs first into a real raid dies alone. Unless Villagers are dying or the
            // enemy is upon them, they draw up out of reach and charge together.
            let post = toward(*a, home, 15);
            let up = reserve.iter().filter(|u| near(u.tile(), *a, 19)).count();
            let struck = reserve.iter().filter(|u| near(u.tile(), *a, 7)).count();
            danger > 7.0
                && self.worker_losses.len() < 3
                && !near(*a, home, 17)
                && struck < 4
                && up * 2 < reserve.iter().filter(|u| near(u.tile(), post, 60)).count()
        }) {
            (self.fight(turn, reserve, &within(12), 10), toward(alarm, home, 15), false)
        } else if !raiders.is_empty() || alarm.is_some() {
            let engaged = self.fight(turn, reserve, raiders, 18);
            let at = raiders
                .iter()
                .min_by_key(|e| (!e.is_military(), distance_squared(e.tile(), home), e.id()))
                .map(Unit::tile)
                .or(alarm)
                .unwrap_or(home);
            (engaged, at, true)
        } else {
            let to = self.goal(home).unwrap_or_else(|| {
                let (w, h) = world.map_size();
                TileCoord::new(w / 2, h / 2)
            });
            (BTreeSet::new(), toward(home, to, 9), true)
        };
        let free: Vec<Unit> =
            reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
        let mut at = self.standable(world, at);
        if world.land_known(home) && !world.land_reachable(home, at) {
            at = self.standable(world, home);
        }
        self.march(turn, &free, at, 6, fight);
    }

    /// While no enemy building is known soldiers go to unseen corners, each alone, and the view
    /// visits them in turn. Rivals of the roll call whom nobody met are looked for during the war.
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
        let ahead = !blind && self.unmet() > 0 && rivals.len() < 3 && soldiers.len() >= 24;
        if !(blind || ahead) || turn.world.seconds() < 1200 || soldiers.len() < 12 {
            self.war.seekers.clear();
            self.war.trail = None;
            return None;
        }
        let wanted = if blind {
            (soldiers.len() / 8).clamp(2, 20)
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
        if self.war.seekers.len() < wanted {
            let mut eyes: Vec<(bool, EntityId, TileCoord)> = Vec::new();
            for u in soldiers {
                let p = self.profile(u.kind());
                if !p.siege && !self.war.seekers.contains_key(&u.id()) {
                    eyes.push((!p.rider, u.id(), u.tile()));
                }
            }
            eyes.sort();
            for (_, id, tile) in eyes.into_iter().take(wanted - self.war.seekers.len()) {
                for host in &mut self.war.hosts {
                    host.front.remove(&id);
                }
                self.war.seekers.insert(id, (tile, 0));
            }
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

    /// The nearest thing to conquer, seen from `from`.
    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| !harmless(k.kind))
            .map(Known::center)
            .min_by_key(|c| (distance_squared(*c, from), *c))
    }

    /// Whom to attack: near, able to train, weak, not feared, not another host's.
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
    fn choose(&self, host: &Host, from: TileCoord, strong: bool, rams: bool) -> Option<(EntityId, Known)> {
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
                    B::LumberCamp | B::MiningCamp | B::Mill if !strong => -30,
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

    /// The host breaks off and gathers on its own side for a while.
    #[allow(clippy::too_many_arguments)]
    fn withdraw(
        &mut self,
        turn: &mut Turn<'_>,
        host: &mut Host,
        front: &[Unit],
        home: TileCoord,
        center: TileCoord,
        fear: u64,
        mood: &'static str,
    ) {
        if let Some(victim) = host.victim.take() {
            self.war.feared.insert(victim, turn.now + fear * turn.hz);
        }
        host.rally = turn.now + 45 * turn.hz;
        host.target = None;
        host.mood = mood;
        self.war.retreat_until = turn.now + 30 * turn.hz;
        let post = self.standable(turn.world, toward(home, center, 11));
        self.march(turn, front, post, 8, false);
    }

    /// Everything a marching host does. Returns where it is.
    #[allow(clippy::too_many_arguments)]
    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        host: &mut Host,
        others: &[u64],
        front: &[Unit],
        enemies: &[Unit],
        advanced: bool,
    ) -> TileCoord {
        let world = turn.world;
        self.keep_victim(turn, host, others, mean(front), home);
        let aim = host
            .target
            .and_then(|id| self.known.get(&id))
            .map(Known::center)
            .or_else(|| self.goal(mean(front)))
            .unwrap_or(mean(front));
        // The head is the soldier with most company near him, closest to the aim.
        let step = front.len().div_ceil(60).max(1);
        let sample: Vec<TileCoord> = front.iter().step_by(step).map(Unit::tile).collect();
        // Five hundred men do not stand within 18 tiles of anybody.
        let spread = (13 + ((front.len() as f64).sqrt() * 0.8) as i32).max(18);
        let lonely = |at: TileCoord| {
            sample.iter().filter(|o| near(**o, at, spread * 2 / 3)).count() * 3 < sample.len()
        };
        let leader = front
            .iter()
            .step_by(step)
            .min_by_key(|u| (lonely(u.tile()), distance_squared(u.tile(), aim), u.id()))
            .map_or(home, Unit::tile);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), leader, spread));
        let heart_of = mean(&group);
        // A real soldier's tile: the mean of a group may lie in a forest or a river.
        let center = group
            .iter()
            .min_by_key(|u| (distance_squared(heart_of, u.tile()), u.id()))
            .map_or(leader, Unit::tile);
        if turn.now < host.rally {
            let post = self.standable(world, toward(home, center, 12));
            self.march(turn, front, post, 8, false);
            host.mood = "rallying";
            return center;
        }

        let mut close: Vec<Unit> =
            enemies.iter().filter(|e| near(e.tile(), center, spread + 1)).copied().collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let mut rams: Vec<Unit> = Vec::new();
        for u in &group {
            if self.profile(u.kind()).siege {
                rams.push(*u);
            }
        }
        // Town arrows are part of the matchup too, but rams soon silence a fort.
        let arrows = self
            .known
            .values()
            .filter(|k| fort(k.kind) && near(k.center(), center, 11))
            .map(|k| if k.kind == B::WatchTower { 1.5 } else { 5.0 })
            .sum::<f64>()
            * if rams.len() >= 2 { 0.5 } else { 1.0 };
        let theirs = self.worth(&armed) + arrows;
        let ours = self.worth(&group);
        let whole = ours + self.worth(&late);
        // Men on foot who turn their backs on riders die without a blow: an even fight is fought.
        let arriving:Vec<_>=late.iter().filter(|u|near(u.tile(),center,spread+9)).copied().collect();
        let ratio = if armed.len() >= 5 {
            let at = mean(&armed);
            let contact = toward(center,at,(gap(center,at)*0.5).round() as i32);
            self.battle(front,&armed,contact,arrows)
        } else {1.0};
        let beaten = theirs > 6.0 && (ratio < 0.79 ||
            (ratio < 1.18 && ours+self.worth(&arriving)*0.55 < theirs * 0.94));
        let owners: BTreeSet<aoe_sdk::PlayerId> = armed.iter().map(Unit::owner).collect();
        let old = host.measure;
        let due = turn.now >= old.1 + 8 * turn.hz;
        if due {
            host.measure = (whole, turn.now);
        }
        let bloody = due
            && turn.now < old.1 + 14 * turn.hz
            && old.0 > 20.0
            && whole < old.0 * 0.75
            && theirs > whole * 0.7;
        if (owners.len() >= 2 && theirs > ours * 0.75 && front.len() < 160) || bloody {
            // Winning one fight is not enough when a third realm arrives, or when the host has
            // just lost a quarter of itself.
            eprintln!("{}s host rallies: worth {whole:.1} was {:.1}", world.seconds(), old.0);
            self.withdraw(turn, host, front, home, center, 180, "rallying");
            return center;
        }
        if beaten && group.len() * 2 < front.len() && !late.is_empty() {
            // A detached head falls back to its own tail.
            let body = self.standable(world, mean(&late));
            self.march(turn, &group, body, 6, false);
            host.mood = "regrouping";
            return center;
        }
        if front.len() < if advanced { 7 } else { 4 } || beaten {
            eprintln!(
                "{}s retreat, {ours:.1} against {theirs:.1}, front {}",
                world.seconds(),
                front.len()
            );
            self.withdraw(turn, host, front, home, center, 400, "retreat");
            if front.len() < 7 {
                // Too few to be a host: they are the guard again.
                host.front.clear();
            }
            return center;
        }

        // The head waits half a minute for the tail, then goes on for two minutes.
        let mut waits = late.len() * 3 > front.len() && turn.now >= host.hurry;
        if waits {
            let since = *host.waiting.get_or_insert(turn.now);
            if turn.now > since + 35 * turn.hz && group.len() >= 12 {
                host.waiting = None;
                host.hurry = turn.now + 120 * turn.hz;
                waits = false;
            }
        } else {
            host.waiting = None;
        }

        // Rams take a Town Center apart under the arrows; swords without them only when they are
        // many.
        let bare_hands = if self.war.ramless { 36 } else { 75 };
        let covered = rams.len() >= 2 || self.war.ramless;
        let strong = advanced && rams.len() >= 2 && group.len() >= 14 || group.len() >= bare_hands;
        let forts: Vec<TileCoord> =
            self.known.values().filter(|k| fort(k.kind)).map(Known::center).collect();
        // Without rams nobody follows an enemy under the arrows of his fort.
        if !strong {
            close.retain(|e| !forts.iter().any(|f| near(*f, e.tile(), 9)));
        }
        let engaged = self.fight(turn, &group, &close, 12);
        let mut free: Vec<Unit> =
            group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();

        let mut target = self.choose(host, center, strong, covered);
        if let Some((id, k)) = target
            && stuck(host, turn, id, gap(center, k.center()) as i64, !engaged.is_empty())
        {
            // Shuffling at a river or before a wall is no progress: tear down what is near for
            // a while, and take another realm.
            eprintln!("{}s stalled on {:?} at {:?}", world.seconds(), k.kind, k.center());
            self.bad_targets.insert(id, turn.now + 240 * turn.hz);
            if let Some(victim) = host.victim.take() {
                self.war.feared.insert(victim, turn.now + 600 * turn.hz);
            }
            host.target = None;
            host.storm = turn.now + 60 * turn.hz;
            self.keep_victim(turn, host, others, center, home);
            target = self.choose(host, center, strong, covered);
        }
        if turn.now < host.storm {
            let beside = self
                .known
                .iter()
                .filter(|(id, k)| {
                    near(k.center(), center, 17)
                        && !matches!(k.kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
                        && !self.bad_target(**id)
                })
                .min_by_key(|(id, k)| (distance_squared(k.center(), center), **id))
                .map(|(id, k)| (*id, *k));
            target = beside.or(target);
        }
        host.target = target.map(|(id, _)| id);

        // The stragglers walk to the group.
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 6, true);

        // Villagers who fled are the realm of tomorrow: a squad always hunts them, and everybody
        // does once nothing is left that trains. A small band hunts nobody else.
        let heart = target.is_some_and(|(_, k)| trains(k.kind));
        let victim = host.victim;
        let reach = if strong { 34 } else { 45 };
        let game = self
            .war
            .prey
            .values()
            .filter(|(owner, t, _)| near(*t, center, reach) || (!heart && Some(*owner) == victim))
            .filter(|(_, t, _)| !forts.iter().any(|s| near(*s, *t, 9)))
            .map(|(_, tile, _)| *tile)
            .min_by_key(|t| (distance_squared(*t, center), *t));
        if let Some(tile) = game {
            let to = self.standable(world, tile);
            let to = self.reach(turn, center, to, tile);
            if !heart || !strong {
                host.mood = "hunting";
                self.march(turn, &free, to, 3, true);
                return center;
            }
            if free.len() >= 30 {
                let mut party = Vec::new();
                for u in &free {
                    if party.len() < 8 && !self.profile(u.kind()).siege {
                        party.push(*u);
                    }
                }
                free.retain(|u| !party.iter().any(|p| p.id() == u.id()));
                self.march(turn, &party, to, 3, true);
            }
        }

        let Some((id, k)) = target else {
            if !strong && self.known.values().any(|k| Some(k.owner) == victim) {
                // Only the town itself is left: the band waits outside its arrows.
                host.mood = "lurking";
                let town = self.goal(center).unwrap_or(center);
                let post = self.standable(world, toward(town, center, 14));
                let post = self.reach(turn, center, post, town);
                self.march(turn, &free, post, 4, true);
                return center;
            }
            host.mood = "searching";
            self.search(turn, home, host, &free, center, waits);
            return center;
        };
        if world.land_known(center)
            && !world.land_reachable(center, self.standable(world, toward(k.center(), center, 6)))
        {
            self.bridge(turn, center, k.center());
        }
        let shown = world.building(id).is_some_and(|b| b.visible);
        if shown && near(k.center(), center, 19) {
            host.mood = "siege";
            // Before a fort the men follow the rams: whoever comes first gets all the arrows.
            let storm = fort(k.kind) && !rams.is_empty();
            // Four rams need no help against a Castle, only a guard outside its arrows.
            let alone = k.kind == B::Castle && rams.len() >= 4;
            let led = !storm || !alone && rams.iter().any(|u| near(u.tile(), k.center(), 7));
            let mut hands = Vec::new();
            let mut behind = Vec::new();
            for u in &free {
                if !led && !self.profile(u.kind()).siege {
                    behind.push(*u);
                } else if u.state.attack_target != Some(id)
                    && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                {
                    hands.push(u.id());
                }
            }
            if !behind.is_empty() {
                let post = self.standable(world, toward(k.center(), center, 13));
                self.march(turn, &behind, post, 5, true);
            }
            // Rams never stop hitting the building.
            for u in &rams {
                if u.state.attack_target != Some(id) && !hands.contains(&u.id()) && u.idle() {
                    hands.push(u.id());
                }
            }
            self.strike(turn, hands, id, true);
            return center;
        }
        host.mood = "marching";
        // Walk in legs, so that the swords do not leave the rams behind.
        let leg = if waits {
            center
        } else if gap(center, k.center()) > 34.0 {
            let ahead = if rams.is_empty() { center } else { mean(&rams) };
            toward(ahead, k.center(), 24)
        } else {
            let side =
                if fort(k.kind) { 12 } else { k.area.width().max(k.area.height()) / 2 + 3 };
            toward(k.center(), center, side)
        };
        let leg = self.standable(world, leg);
        // A straight leg may end in a cul-de-sac: then the known way to the goal itself is walked.
        let post = self.standable(world, k.center());
        let leg = if world.land_known(center)
            && !world.land_reachable(center, leg)
            && world.land_reachable(center, post)
        {
            post
        } else {
            self.reach(turn, center, leg, k.center())
        };
        self.march(turn, &free, leg, 3, true);
        center
    }

    /// `to` itself, or as near to the goal as the known ground allows.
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

    // Close fights use the engine's autonomous contact targeting (a melee unit
    // will hit the enemy in reach). Explicit long chases interfere with that.
    // Send arriving groups to distinct parts of the contact line. Use manual
    // focus for an exposed engine, a counter, or a casualty about to fall.
    fn fight(&mut self, turn:&mut Turn<'_>, group:&[Unit], enemies:&[Unit], reach:i32)
        -> BTreeSet<EntityId>
    {
        let mut engaged=BTreeSet::new();
        if group.is_empty() || enemies.is_empty(){return engaged}
        let mut grid=BTreeMap::<(i32,i32),Vec<usize>>::new();
        let mut targets=Vec::new();
        let mut by_id=BTreeMap::new();
        let cell=|at:TileCoord|(at.x/8,at.y/8);
        for e in enemies {
            if self.bad_target(e.id()) {continue}
            let p=self.profile(e.kind());
            let i=targets.len();
            by_id.insert(e.id(),i);
            grid.entry(cell(e.tile())).or_default().push(i);
            targets.push((*e,p,0usize));
        }
        let mut volleys=BTreeMap::<EntityId,Vec<EntityId>>::new();
        let mut arrive=BTreeMap::<(i32,i32),Vec<Unit>>::new();
        for u in group {
            let at=u.tile();
            let p=self.profile(u.kind());
            if p.siege {continue}
            let spear=p.line==UnitKind::Spearman;
            if let Some(i)=u.state.attack_target.and_then(|id|by_id.get(&id).copied()) {
                let (e,_,load)=&mut targets[i];
                if near(e.tile(),at,if p.ranged {6} else {3}) {
                    *load+=1;
                    engaged.insert(u.id());
                    continue
                }
            }
            let (cx,cy)=cell(at);
            let mut best=None;
            let mut immediate=false;
            for dy in -2..=2 {
                for dx in -2..=2 {
                    let Some(ids)=grid.get(&(cx+dx,cy+dy)) else {continue};
                    for &i in ids.iter().take(80) {
                        let (e,q,load)=&targets[i];
                        let dist=distance_squared(at,e.tile());
                        if dist>i64::from(reach*reach){continue}
                        let counter=spear&&q.rider || p.rider&&q.ranged || q.siege;
                        let mut score=dist as i32;
                        if counter {score-=16;}
                        if e.state.hp<=16 {score-=4;}
                        if e.kind()==UnitKind::Villager {score+=if enemies.len()>10 {9}else{0};}
                        if *load>=4 {score+=15;}
                        if best.is_none_or(|old|(score,i)<old) {
                            best=Some((score,i));
                            immediate=dist<=9 || counter&&dist<49 || p.ranged || enemies.len()<10;
                        }
                    }
                }
            }
            let Some((_,i))=best else {continue};
            let (e,_,load)=&mut targets[i];
            if immediate && *load<5 && (volleys.len()<12 || volleys.contains_key(&e.id()))
                && turn.sent+volleys.len()<36 {
                *load+=1;
                self.war.sent.remove(&u.id());
                volleys.entry(e.id()).or_default().push(u.id());
                engaged.insert(u.id());
            } else {
                // A cohort on the move keeps its standing attack-move for several
                // seconds; only idle men and those marching elsewhere turn here.
                if u.state.attack_target.is_none_or(|id| !by_id.contains_key(&id)) {
                    arrive.entry(cell(e.tile())).or_default().push(*u);
                }
                engaged.insert(u.id());
            }
        }
        for (target,units) in volleys {
            self.strike(turn,units,target,false);
        }
        let mut blocks:Vec<_>=arrive.into_iter().collect();
        blocks.sort_by_key(|(_,company)|std::cmp::Reverse(company.len()));
        for (key,company) in blocks.into_iter().take(9) {
            if turn.sent>=42 {break}
            let at=targets[grid[&key][0]].0.tile();
            self.march(turn,&company,at,1,true);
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
            let wait = if u.idle() { 3 } else { 21 };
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
        let mut bands:Vec<_>=parties.into_values().collect();
        bands.sort_by_key(|band|std::cmp::Reverse(band.len()));
        for units in bands.into_iter().take(9) {
            if turn.sent>=48 {break}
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

    /// No enemy known: the whole host visits one likely start after another. Where the road
    /// ends at water it builds a bridge.
    fn search(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        host: &mut Host,
        units: &[Unit],
        center: TileCoord,
        gathering: bool,
    ) {
        if gathering || units.is_empty() || !self.due("search", turn.now, turn.hz) {
            return;
        }
        let world = turn.world;
        let spots = search_spots(world.map_size(), home);
        // On the first round only places nobody has seen: a town in seen country is known.
        while host.spot < spots.len() && world.visibility(spots[host.spot]) != Visibility::Unexplored
        {
            host.spot += 1;
        }
        let mut goal = spots[host.spot % spots.len()];
        if let Some((trail, at)) = self.war.trail {
            if near(trail, center, 12) || turn.now > at + 240 * turn.hz {
                self.war.trail = None;
            } else {
                goal = trail;
            }
        }
        // The goal is done with when seen from close by, or when the army stops getting nearer.
        let distance = gap(center, goal) as i64;
        if distance + 4 < host.best || host.since == 0 {
            host.best = distance;
            host.since = turn.now;
        }
        if distance < 14 || turn.now > host.since + 100 * turn.hz {
            host.spot += 1;
            self.war.trail = None;
            host.best = i64::MAX;
            host.since = 0;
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

    /// Lay a bridge from the bank near `at` toward the goal, or finish the one that was begun.
    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if turn.bank.wood < 25 || turn.bank.stone < 5 || !self.due("bridge", turn.now, 14 * turn.hz)
        {
            return;
        }
        let world = turn.world;
        let mut hands: Vec<Unit> = world.my_units(Some(UnitKind::Villager));
        hands.retain(|v| !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding));
        let span = world.my_buildings(Some(B::Bridge)).into_iter().find(|b| !b.complete());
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
        if world.seconds() < 120 {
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
                    (16, 0), (11, 11), (0, 16), (-11, 11), (-16, 0), (-11, -11), (0, -16), (11, -11),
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

// An alarm has a location. Two raids on opposite sides of the town need two
// interception points; marching to their average leaves both unopposed.
struct Raid {
    town: TileCoord,
    at: TileCoord,
    enemies: Vec<Unit>,
    guards: Vec<Unit>,
    power: f64,
    request: f64,
    critical: bool,
}

impl Ai {
    fn intercept(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        soldiers: &[Unit],
        reserve: &mut Vec<Unit>,
        fronts: &mut [Vec<Unit>;HOSTS],
        enemies: &[Unit],
    ) -> (TileCoord, f64) {
        let world=turn.world;
        let towns:Vec<_>=world.my_complete_buildings(Some(B::TownCenter))
            .iter().map(|b|b.center()).collect();
        let forts:Vec<_>=self.known.values().filter(|k|fort(k.kind)).map(Known::center).collect();
        let mut raids: Vec<Raid>=Vec::new();
        // Sort by proximity to a TC so the first members fix a meaningful front.
        let mut contacts: Vec<_>=enemies.iter().filter(|e| dangerous(world,e)).map(|e|{
            let pos=e.tile();
            let town=towns.iter().copied().min_by_key(|t|distance_squared(*t,pos)).unwrap_or(home);
            (distance_squared(pos,town),town,*e)
        }).collect();
        contacts.sort_unstable_by_key(|(d,_,e)|(*d,e.id()));
        for (d,town,e) in contacts {
            let at=e.tile();
            if d>32*32 && !(d<53*53 && self.plots.iter().any(|r|near(middle(*r),at,10))) {continue}
            if d>17*17 && forts.iter().any(|f|near(*f,at,12)) {continue}
            let i=raids.iter().position(|r|near(r.at,at,18)).unwrap_or(raids.len());
            if i>=6 {continue}
            if i==raids.len(){
                raids.push(Raid{town,at,enemies:vec![],guards:vec![],power:0.,request:0.,critical:d<=19*19});
            }
            raids[i].enemies.push(e);
        }
        let mut danger=0.0;
        for r in &mut raids {
            r.at=mean(&r.enemies);
            r.power=self.worth(&r.enemies);
            danger+=r.power;
            let deaths=self.worker_losses.iter().filter(|(_,t)|near(*t,r.at,22)).count();
            r.critical |= deaths>=2;
            r.request=if r.critical {1.56*r.power+4.0} else {1.24*r.power+2.0};
        }
        raids.sort_by(|a,b| {
            let score=|r:&Raid| r.power * if r.critical {1.8} else {1.0};
            score(b).total_cmp(&score(a))
        });
        if let Some(r)=raids.first(){
            self.war.alarm=Some((danger,r.at,turn.now));
        }
        let alarm=self.war.alarm.filter(|(_,_,at)|turn.now < at+18*turn.hz);
        let danger=alarm.map_or(0.0,|a|a.0);
        let mut selected=BTreeSet::new();
        let recall=danger>4.0 && self.worth(reserve)<danger*1.38+5.0;
        let mut candidates:Vec<_>=soldiers.iter().copied()
            .filter(|u|!self.profile(u.kind()).siege).collect();
        let local:BTreeSet<_>=reserve.iter().map(Unit::id).collect();
        for r in &mut raids {
            let mut have=0.0;
            // Do not unpick the last assignment over small differences in distance.
            candidates.sort_by_cached_key(|u|{
                let mut cost=gap(u.tile(),r.at) as i32;
                if !local.contains(&u.id()){cost+=20;}
                if self.war.sent.get(&u.id()).is_some_and(|(to,_)|near(*to,r.at,10)){cost-=6;}
                (cost,u.id())
            });
            for u in &candidates {
                if have>=r.request {break}
                if selected.contains(&u.id()) || (!local.contains(&u.id())
                    && (!recall || (!r.critical && !near(u.tile(),r.at,80)))) {continue}
                have+=self.profile(u.kind()).worth * (0.25+0.75*f64::from(u.health()));
                selected.insert(u.id());
                r.guards.push(*u);
            }
            if r.guards.is_empty() {continue}
            let present:Vec<Unit>=r.guards.iter().filter(|u|near(u.tile(),r.at,18)).copied().collect();
            let close=self.worth(&present);
            let hold=close < r.power*0.8 && !near(r.at,r.town,10);
            let range=if hold {5} else {15};
            let engaged=self.fight(turn,&r.guards,&r.enemies,range);
            let free:Vec<_>=r.guards.iter().filter(|u|!engaged.contains(&u.id())).copied().collect();
            let rally=if hold {toward(r.town,r.at,5)} else {r.at};
            let point=self.standable(world,rally);
            self.march(turn,&free,point,3,!hold);
        }
        if !selected.is_empty(){
            for (host,front) in self.war.hosts.iter_mut().zip(fronts.iter_mut()) {
                host.front.retain(|id|!selected.contains(id));
                front.retain(|u|!selected.contains(&u.id()));
            }
            reserve.retain(|u|!selected.contains(&u.id()));
        }
        let base=raids.first().map_or(home,|r|r.town);
        if !reserve.is_empty() {
            let guard=self.worth(reserve);
            let weak:Vec<_>=enemies.iter().filter(|u|!dangerous(world,u) && near(u.tile(),base,19)).copied().collect();
            let watch=alarm.filter(|a|a.0>3.0).map(|a|a.1);
            let cover=if watch.is_some(){&[][..]}else{&weak[..]};
            // Spare companies close up behind the main battle or assemble near the gate.
            self.defend(turn,base,reserve,cover,watch,guard,danger);
        }
        (base,danger)
    }
}

// Short fight forecast for a marching host. In a long column the last ranks
// may be 45 seconds away; give their first blows an arrival time.
#[derive(Clone,Copy,Default)]
struct Cohort {
    heads:f64,
    life:f64,
    attack:f64,
    armour:f64,
    cadence:f64,
    ranged:bool,
    kind:Option<UnitKind>,
    arrivals:[f64;5],
}

fn weapon(kind:UnitKind, ranged:bool, horse:bool)->(f64,f64,f64) {
    use UnitKind::*;
    // Attack, base armour and period, from military.md and economy/{castle,imperial}.
    match kind {
        Militia=>(4.,0.,2.),
        ManAtArms=>(6.,0.,2.),
        LongSwordsman=>(9.,1.,2.),
        TwoHandedSwordsman=>(12.,1.,2.),
        Champion=>(14.,1.,2.),
        Spearman=>(3.,0.,3.),
        Pikeman=>(4.,0.,3.),
        Halberdier=>(6.,0.,3.),
        Knight=>(10.,2.,1.8),
        Cavalier=>(12.,2.,1.8),
        Paladin=>(14.,2.,1.9),
        LightCavalry|Hussar=>(7.,0.,2.),
        Archer=>(4.,0.,2.),
        _ if ranged=>(7.,0.,2.),
        _ if horse=>(10.,2.,1.9),
        _=>(9.,1.,2.),
    }
}

impl Ai {
    fn cohorts(&mut self, us:&[Unit], point:TileCoord)->Vec<Cohort> {
        let mut lines:BTreeMap<u16,Cohort>=BTreeMap::new();
        for u in us {
            let p=self.profile(u.kind());
            if p.siege || !u.is_military() {continue}
            let row=lines.entry(u.kind() as u16).or_insert_with(||{
                let (attack,armour,cadence)=weapon(u.kind(),p.ranged,p.rider);
                Cohort{attack,armour,cadence,ranged:p.ranged,kind:Some(u.kind()),..Cohort::default()}
            });
            let walk=(gap(u.tile(),point)-if p.ranged {11.0}else{6.0}).max(0.);
            let eta=(walk/if p.rider{4.6}else{3.1}) as usize;
            if eta>=5 {continue}
            row.arrivals[eta]+=1.0;
            row.life+=f64::from(u.state.hp);
            row.heads+=1.;
        }
        let mut rows:Vec<_>=lines.into_values().filter(|r|r.heads>0.).collect();
        rows.sort_by(|a,b| b.heads.total_cmp(&a.heads));
        rows.truncate(12);
        rows
    }

    /// Approximate simultaneous attrition for five three-second exchanges.
    /// Losses are distributed over the mix, with a second rank waiting in
    /// especially dense melee. All prices are irrelevant once the battle starts.
    fn battle(&mut self, us:&[Unit], them:&[Unit], point:TileCoord, towers:f64)->f64 {
        let a=self.cohorts(us,point);
        let b=self.cohorts(them,point);
        if b.is_empty(){return 2.0}
        if a.is_empty(){return 0.0}
        let simulate = |rows:&[Cohort],foe:&[Cohort]| {
            let count=foe.iter().map(|r|r.heads).sum::<f64>();
            let mut vitality=[0.;5];
            let mut blows=[0.;5];
            for r in rows {
                let rate=foe.iter().map(|f|{
                    let bonus=rules::unit_counter_bonus(r.kind.unwrap(),f.kind.unwrap()) as f64;
                    let armour=f.armour+if r.ranged {2.}else{0.};
                    f.heads*(r.attack+bonus-armour).max(1.)
                }).sum::<f64>()/(count*r.cadence);
                for i in 0..5{
                    vitality[i]+=r.arrivals[i]*r.life/r.heads;
                    blows[i]+=r.arrivals[i]*rate;
                }
            }
            (vitality,blows)
        };
        let (av,ad)=simulate(&a,&b);
        let (bv,bd)=simulate(&b,&a);
        let (mut hp,mut fire,mut foe,mut harm)=(0.,0.,0.,0.);
        for i in 0..5 {
            hp+=av[i]; fire+=ad[i];
            foe+=bv[i]; harm+=bd[i];
            if hp<=0. || foe<=0. {continue}
            let hit=(3.*(fire.min(50.+foe*0.19))).min(foe);
            let hurt=(3.*(harm.min(50.+hp*0.19)+towers*4.)).min(hp);
            fire*=1.-hurt/hp;
            harm*=1.-hit/foe;
            hp-=hurt;
            foe-=hit;
        }
        let total=av.iter().sum::<f64>()+bv.iter().sum::<f64>();
        1.+(hp-foe)/total.max(1.)
    }
}
