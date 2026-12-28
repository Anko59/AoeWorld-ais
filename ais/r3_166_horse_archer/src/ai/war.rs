//! The tide: up to four hosts of foot, each on its own victim, and a fifth beyond the sea. The first
//! dozen men march in the Feudal Age; whoever is trained near a host walks straight to it.
//! (r3_127; scouts, bridges and the hunt for the last men come from Harvest Ledger and Three Lances.
//! New: hosts that walk leave alone what lies beyond the water, and the men who landed there fight
//! as a host of their own with the beach for a home.)
use super::foresight::{self, Plan, Side};
use super::{Ai, Ask, Known, Turn, dangerous, gap, near, reckon, toward, trains};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind, UnitTask,
    Visibility, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Units in one group order.
const CHUNK: usize = 40;
const HOSTS: usize = 5;
/// The host of those who came by ship. All others walk from home.
const ISLE: usize = 4;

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
    /// Since when it waits for stragglers, and until when it no longer does.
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
    /// It came over the sea.
    isle: bool,
}

#[derive(Default)]
pub struct War {
    hosts: [Host; HOSTS],
    launches: u32,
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
    /// Men on their way under a roof, and how many went so far.
    pub entering: BTreeMap<EntityId, u64>,
    pub manned: u32,
    /// Some host has the enemy before it.
    pub engaged: bool,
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
                format!(
                    "{}host {} at {:?} victim {:?} {}",
                    if h.isle { "isle " } else { "" },
                    h.front.len(),
                    h.place,
                    h.victim,
                    h.mood
                )
            })
            .collect();
        format!(
            "launches {} manned {} seekers {} | {} |",
            self.launches,
            self.manned,
            self.seekers.len(),
            hosts.join(" | ")
        )
    }

    pub fn feared(&self, owner: u64, now: u64) -> bool {
        self.feared.get(&owner).is_some_and(|until| *until > now)
    }

    /// Whether this man marches with a host.
    pub fn marches(&self, id: EntityId) -> bool {
        self.hosts.iter().any(|h| h.front.contains(&id))
    }

    /// The soldiers of one realm seen lately, by kind.
    pub fn host_of(&self, owner: u64) -> reckon::Force {
        let mut all = reckon::Force::new();
        for (who, _, _, kind) in self.foes.values() {
            if *who == owner {
                *all.entry(*kind).or_default() += 1.0;
            }
        }
        all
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

    /// Where the biggest host of at least `size` men stands that Villagers can follow on foot.
    pub fn spearhead(&self, size: usize) -> Option<TileCoord> {
        self.hosts
            .iter()
            .filter(|h| !h.isle && h.front.len() >= size && h.victim.is_some())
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
            let rider = rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5;
            // A Knight rides down more men than his price says; a ram fights nobody.
            let edge = if p.siege {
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

    /// Whether a host can get at this building: on foot from home, or from the beach.
    fn in_reach(&self, id: EntityId, isle: bool) -> bool {
        if isle { self.sea.on_isle(id) } else { !self.sea.is_far(id) }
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
        // Whoever has a seat in a ship, or holds a shore that is won, is not ours to move.
        soldiers.retain(|u| !self.profile(u.kind()).naval && !self.sea.away(u.id()));
        if world.seconds() < 60 && self.war.spy.is_none() {
            self.war.spy = soldiers.iter().find(|u| u.kind() == rider).map(Unit::id);
        }
        let mut spy = soldiers.iter().find(|u| Some(u.id()) == self.war.spy).copied();
        if spy.is_none() && soldiers.len() >= 12 && self.known.len() < 60 {
            // One soldier takes the dead Scout's place.
            spy = soldiers
                .iter()
                .find(|u| !self.profile(u.kind()).siege && !self.sea.ashore.contains(&u.id()))
                .copied();
            self.war.spy = spy.map(|u| u.id());
        }
        soldiers.retain(|u| Some(u.id()) != self.war.spy && u.kind() != UnitKind::Scout);
        let mut enemies = world.visible_enemies();
        enemies.retain(|e| !self.profile(e.kind()).naval);
        self.watch(turn, &soldiers, &enemies);
        if let Some(spy) = spy {
            self.scout(turn, home, spy);
        }

        let (landed, mut soldiers): (Vec<Unit>, Vec<Unit>) =
            soldiers.into_iter().partition(|u| self.sea.ashore.contains(&u.id()));
        let seeker = self.seek(turn, home, &soldiers, &enemies);
        soldiers.retain(|u| !self.war.seekers.contains_key(&u.id()));
        let alive: BTreeSet<EntityId> =
            soldiers.iter().chain(landed.iter()).map(|u| u.id()).collect();
        self.war.sent.retain(|id, _| alive.contains(id));
        self.war.feared.retain(|_, until| *until > turn.now);
        // The host beyond the sea is whoever stands there.
        self.war.hosts[ISLE].isle = true;
        for host in &mut self.war.hosts[..ISLE] {
            host.front.retain(|id| !landed.iter().any(|u| u.id() == *id));
        }
        self.war.hosts[ISLE].front = landed.iter().map(Unit::id).collect();
        let mut fronts: [Vec<Unit>; HOSTS] = Default::default();
        for (host, front) in self.war.hosts.iter_mut().zip(fronts.iter_mut()).take(ISLE) {
            host.front.retain(|id| alive.contains(id));
            front.extend(soldiers.iter().filter(|u| host.front.contains(&u.id())));
        }
        fronts[ISLE] = landed;
        // Nobody is left to walk to: the hosts come home and wait for their ships.
        if self.sea.holding() {
            for i in 0..ISLE {
                let idle = self.war.hosts[i].victim.is_none_or(|v| {
                    !self
                        .known
                        .iter()
                        .any(|(id, k)| k.owner == v && trains(k.kind) && !self.sea.is_far(*id))
                });
                if idle && !fronts[i].is_empty() {
                    self.war.hosts[i] = Host::default();
                    fronts[i].clear();
                }
            }
        }
        let mut reserve: Vec<Unit> = soldiers
            .iter()
            .filter(|u| !self.war.hosts.iter().any(|h| h.front.contains(&u.id())))
            .copied()
            .collect();

        // --- Home: whoever is near any of my buildings gets fought.
        // Nobody runs under the arrows of an enemy fort for a camp that stands beside it.
        let forts: Vec<TileCoord> =
            self.known.values().filter(|k| fort(k.kind)).map(Known::center).collect();
        let holdings: Vec<TileCoord> = self
            .plots
            .iter()
            .map(|r| TileCoord::new((r.min.x + r.max.x) / 2, (r.min.y + r.max.y) / 2))
            .filter(|c| near(*c, home, 70) && !near(*c, home, 18))
            .filter(|c| !forts.iter().any(|f| near(*f, *c, 13)))
            .collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), home, 28) || holdings.iter().any(|t| near(e.tile(), *t, 11)))
            .take(120)
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders.iter().filter(|e| dangerous(world, e)).copied().collect();
        let seen = self.worth(&armed);
        if seen > 0.0 {
            self.war.alarm = Some((seen, mean(&armed), turn.now));
        }
        // What was at the gate a moment ago still is, also when the view is elsewhere.
        let alarm = self.war.alarm.filter(|(_, _, at)| turn.now < at + 14 * turn.hz);
        let danger = alarm.map_or(0.0, |a| a.0);
        let raid = alarm.map_or(home, |a| a.1);
        let crisis = self.worker_losses.iter().filter(|(_, t)| near(*t, raid, 32)).count() >= 3;
        let towns = world.my_complete_buildings(Some(B::TownCenter));
        let base = towns
            .iter()
            .min_by_key(|t| (distance_squared(t.center(), raid), t.id()))
            .map_or(home, |b| b.center());
        let coming = self.worth(&reserve);
        // Relief: only the strength that is missing comes back, from the nearest host.
        if danger > 4.0 && coming < danger * 1.1 + 3.0 && self.due("relieve", turn.now, 12 * turn.hz)
        {
            let nearest = (0..ISLE)
                .filter(|i| !fronts[*i].is_empty())
                .map(|i| (gap(mean(&fronts[i]), raid), i))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((far, i)) = nearest {
                let mut shortfall = danger * 1.32 + 3.0 - coming;
                if shortfall > 0.0 && (crisis || far < 95.0 || danger > 14.0) {
                    fronts[i].sort_by_key(|u| {
                        (self.profile(u.kind()).siege, distance_squared(u.tile(), raid), u.id())
                    });
                    for u in &fronts[i] {
                        let p = self.profile(u.kind());
                        if shortfall <= 0.0 || p.siege || (!crisis && !near(u.tile(), raid, 95)) {
                            break;
                        }
                        shortfall -= p.worth;
                        self.war.hosts[i].front.remove(&u.id());
                        self.war.sent.remove(&u.id());
                        reserve.push(*u);
                    }
                    fronts[i].retain(|u| self.war.hosts[i].front.contains(&u.id()));
                }
            }
        }
        // A handful at the fields does not hold a great army at home.
        let quiet = danger < 3.0 || danger * 5.0 < coming;
        // --- Whoever was trained nearer to a host than to the town walks straight to it.
        if quiet && turn.now >= self.war.retreat_until {
            let places: Vec<(usize, TileCoord)> = (0..ISLE)
                .filter(|i| fronts[*i].len() >= 6)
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
        // Those at the end of the list march: the rams always, the wounded stay with the fields.
        present.sort_by_key(|u| (self.profile(u.kind()).siege, u.health() > 0.55, u.id()));
        let mut rams = 0;
        for u in &present {
            rams += usize::from(self.profile(u.kind()).siege);
        }
        let guard = self.worth(&present);
        let lost = self.man_roofs(turn, &reserve, &armed);
        if !self.war.entering.is_empty() {
            reserve.retain(|u| !self.war.entering.contains_key(&u.id()));
        }
        if !reserve.is_empty() {
            // Who loses in the open stands under the arrows, whatever the prices say.
            let guard = if lost { guard.min(danger * 0.8) } else { guard };
            self.defend(turn, base, &reserve, &raiders, alarm.map(|a| a.1), guard, danger);
        }

        // --- Launch and reinforce: up to four hosts, each on its own victim.
        let age = world.economy().map(|e| e.age());
        let advanced = matches!(age, Some(Age::Castle | Age::Imperial));
        let ready = turn.now >= self.war.retreat_until
            && quiet
            && self.war.hosts[..ISLE].iter().all(|h| h.rally <= turn.now);
        let marching: Vec<usize> = (0..ISLE).filter(|i| !fronts[*i].is_empty()).collect();
        let taken: Vec<u64> = marching.iter().filter_map(|i| self.war.hosts[*i].victim).collect();
        if marching.is_empty() {
            // No Feudal trickle: early raids killed more of our soldiers than they were worth.
            // Every later host is larger and must be superior to the force already seen.
            let need = if advanced {
                34.0 + 10.0 * f64::from(self.war.launches.min(6))
            } else {
                f64::INFINITY
            };
            // Without rams a host only feeds the arrows of the first Town Center it meets.
            let armed = rams >= 2 || self.war.ramless || guard > need * 1.8;
            if ready && armed && guard > need && self.due("council", turn.now, 4 * turn.hz) {
                let men = reckon::force(&present);
                let plan = self.best_plan(turn, &men, rams, base, &[], &[0.5, 0.67, 0.8]);
                if let Some(plan) = plan.filter(|p| p.gain > 0.0) {
                    self.launch(turn, 0, plan, &present);
                } else if !self.sea.holding()
                    && !self.known.iter().any(|(id, k)| trains(k.kind) && !self.sea.is_far(*id))
                    && guard > 60.0
                {
                    // Nobody is known: the host itself goes and looks.
                    let plan = Plan { victim: u64::MAX, share: 0.6, gain: 0.0 };
                    self.launch(turn, 0, plan, &present);
                } else if guard > 240.0
                    && let Some(victim) = self.next_victim(turn, base, home, &[], false)
                    && guard > 1.3 * self.foe_strength(Some(victim))
                {
                    // An army that no plan likes still wins nothing at home.
                    self.launch(turn, 0, Plan { victim, share: 0.75, gain: 0.0 }, &present);
                }
            }
        } else if let Some(free) = (0..ISLE).find(|i| fronts[*i].is_empty())
            && marching.iter().all(|i| fronts[*i].len() >= 80)
            && self
                .next_victim(turn, base, home, &taken, false)
                .is_some_and(|v| !taken.contains(&v))
        {
            // Another realm at the same time, if that wins on paper too.
            if ready && guard > 90.0 && self.due("council", turn.now, 4 * turn.hz) {
                let men = reckon::force(&present);
                let plan = self.best_plan(turn, &men, rams, base, &taken, &[0.5, 0.65]);
                if let Some(plan) = plan.filter(|p| p.gain > 0.0) {
                    self.launch(turn, free, plan, &present);
                } else if present.len() >= 110
                    && let Some(weak) = marching.iter().min_by_key(|i| fronts[**i].len())
                {
                    self.war.hosts[*weak].front.extend(present.iter().skip(60).map(|u| u.id()));
                }
            }
        } else if ready {
            // No pause: every full company follows.
            let stay = if advanced { (soldiers.len() / 3).clamp(12, 50) } else { 8 };
            // Rams go with half a company: the host outside the walls waits for them.
            let company = if !advanced {
                8
            } else if rams >= 2 {
                12
            } else {
                22
            };
            if present.len() >= stay + company {
                let weak =
                    marching.iter().min_by_key(|i| fronts[**i].len()).copied().unwrap_or(0);
                self.war.hosts[weak].front.extend(present.iter().skip(stay).map(|u| u.id()));
            }
        }
        // One host of three hundred takes one town at a time while the last realms build new ones.
        if ready
            && let Some(free) = (0..ISLE).find(|i| self.war.hosts[*i].front.is_empty())
            && let Some(big) = marching.iter().copied().find(|i| fronts[*i].len() >= 200)
        {
            let from = mean(&fronts[big]);
            let victim = self.next_victim(turn, from, home, &taken, false);
            let other = victim.is_some_and(|v| !taken.contains(&v));
            let force = self.worth(&fronts[big]);
            if (other || fronts[big].len() >= 320) && force * 0.45 > self.foe_strength(None) {
                let mut rear: Vec<(i64, EntityId)> = fronts[big]
                    .iter()
                    .map(|u| (-distance_squared(u.tile(), from), u.id()))
                    .collect();
                rear.sort_unstable();
                rear.truncate(fronts[big].len() / 2);
                let rear: BTreeSet<EntityId> = rear.into_iter().map(|(_, id)| id).collect();
                eprintln!(
                    "{}s host {big} splits, {} go at {victim:?}",
                    world.seconds(),
                    rear.len()
                );
                self.war.hosts[big].front.retain(|id| !rear.contains(id));
                fronts[big].retain(|u| !rear.contains(&u.id()));
                self.war.hosts[free] = Host {
                    front: rear,
                    victim,
                    heart: turn.now,
                    mood: "split",
                    ..Host::default()
                };
            }
        }
        self.war.engaged = false;
        for i in 0..HOSTS {
            if !fronts[i].is_empty() {
                let mut host = std::mem::take(&mut self.war.hosts[i]);
                let others: Vec<u64> = self.war.hosts.iter().filter_map(|h| h.victim).collect();
                // The men ashore fall back to their beach, not to a town beyond the water.
                let back = if i == ISLE { self.sea.beach().unwrap_or(home) } else { home };
                let place =
                    self.campaign(turn, back, &mut host, &others, &fronts[i], &enemies, advanced);
                host.place = if host.front.is_empty() { None } else { Some(place) };
                self.war.hosts[i] = host;
            }
        }
        self.look(turn, home, seeker, spy.map(|u| u.tile()), danger > 0.0);
    }

    fn launch(&mut self, turn: &Turn<'_>, i: usize, plan: Plan, units: &[Unit]) {
        self.war.launches += 1;
        eprintln!("{}s {plan:?}", turn.world.seconds());
        let victim = Some(plan.victim).filter(|v| *v != u64::MAX);
        // The guard that the plan leaves with the fields.
        let stay = (units.len() as f64 * (1.0 - plan.share)) as usize;
        let stay = stay.clamp(units.len().min(10), 90);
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
            units.len() - stay
        );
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
        let (engaged, at, fight) = if let Some(alarm) = alarm.filter(|_| danger > guard * 1.15) {
            let close: Vec<Unit> =
                raiders.iter().filter(|e| near(e.tile(), home, 11)).copied().collect();
            (self.fight(turn, reserve, &close, 10), toward(home, alarm, 4), false)
        } else if let Some(alarm) = alarm.filter(|a| {
            // Whoever runs first into a real raid dies alone: 33 fell so for 24. Unless Villagers
            // are dying or the enemy is upon them, they draw up out of reach and charge together.
            let post = toward(*a, home, 15);
            let up = reserve.iter().filter(|u| near(u.tile(), *a, 19)).count();
            let struck = reserve.iter().filter(|u| near(u.tile(), *a, 7)).count();
            danger > 7.0
                && self.worker_losses.len() < 3
                && !near(*a, home, 17)
                && struck < 4
                && up * 2 < reserve.iter().filter(|u| near(u.tile(), post, 60)).count()
        }) {
            let close: Vec<Unit> =
                raiders.iter().filter(|e| near(e.tile(), home, 12)).copied().collect();
            (self.fight(turn, reserve, &close, 10), toward(alarm, home, 15), false)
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
    /// visits them in turn. Enemy units met far from home show where to look next.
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
            .filter(|(id, k)| {
                trains(k.kind) && !self.bad_target(**id) && !self.sea.is_far(**id)
            })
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
        let wanted = if blind && !self.sea.holding() {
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

    /// The nearest thing to conquer, seen from `from`.
    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| !harmless(k.kind))
            .map(Known::center)
            .min_by_key(|c| (distance_squared(*c, from), *c))
    }

    /// Whom to attack: near, able to train, weak, reachable, not feared, not another host's.
    fn next_victim(
        &self,
        turn: &Turn<'_>,
        from: TileCoord,
        home: TileCoord,
        taken: &[u64],
        isle: bool,
    ) -> Option<u64> {
        let mut burden: BTreeMap<u64, f64> = BTreeMap::new();
        for k in self.known.values().filter(|k| k.kind == B::Castle) {
            *burden.entry(k.owner).or_default() += 22.0;
        }
        for (owner, _, worth, _) in self.war.foes.values() {
            *burden.entry(*owner).or_default() += worth * 0.35;
        }
        let mut heads: BTreeMap<u64, f64> = BTreeMap::new();
        for (_, k) in self.known.iter().filter(|(id, k)| {
            trains(k.kind) && !self.bad_target(**id) && self.in_reach(**id, isle)
        }) {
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
            let isle = host.isle;
            let rest = |heart: bool| {
                self.known.iter().any(|(id, k)| {
                    k.owner == victim
                        && !harmless(k.kind)
                        && !self.bad_target(*id)
                        && self.in_reach(*id, isle)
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
        host.victim = self.next_victim(turn, from, home, others, host.isle);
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
                Some(k.owner) == host.victim
                    && !harmless(k.kind)
                    && !self.bad_target(**id)
                    && self.in_reach(**id, host.isle)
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
            .min_by_key(|u| (lonely(u.tile()), distance_squared(u.tile(), aim), u.id()))
            .map_or(home, Unit::tile);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), leader, spread));
        let middle = mean(&group);
        // A real soldier's tile: the mean of a group may lie in a forest or a river.
        let center = group
            .iter()
            .min_by_key(|u| (distance_squared(middle, u.tile()), u.id()))
            .map_or(leader, Unit::tile);
        if turn.now < host.rally {
            let post = self.standable(world, toward(home, center, 12));
            self.march(turn, front, post, 8, false);
            host.mood = "rallying";
            return center;
        }

        let close: Vec<Unit> =
            enemies.iter().filter(|e| near(e.tile(), center, spread + 1)).copied().collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        // Town arrows are part of the matchup too. The parent fed 38 men into a 412-man
        // army because only the visible soldiers were counted.
        let mut rams: Vec<Unit> = Vec::new();
        for u in &group {
            if self.profile(u.kind()).siege {
                rams.push(*u);
            }
        }
        // Rams soon silence a fort.
        let arrows = self
            .known
            .values()
            .filter(|k| fort(k.kind) && near(k.center(), center, 11))
            .map(|k| if k.kind == B::WatchTower { 1.5 } else { 5.0 })
            .sum::<f64>()
            * if rams.len() >= 2 { 0.5 } else { 1.0 };
        let theirs = self.worth(&armed) + arrows;
        let ours = self.worth(&group);
        let late_worth = self.worth(&late);
        let few = if advanced { 7 } else { 3 };
        let whole = ours + late_worth;
        // The fight is played through: kinds, numbers, forts, and the tail that comes up while the
        // head already strikes. Men on foot who turn their backs on riders die without a blow, so
        // only a fight that costs far more than it brings is refused.
        self.war.engaged |= armed.len() >= 3;
        let (mut beaten, mut early) = (false, false);
        if armed.len() >= 5 {
            let foe =
                Side { now: reckon::force(&armed), later: Vec::new(), forts: arrows * 0.12 };
            let bad = |end: &foresight::Outcome| !end.won && end.killed < 0.55 * end.lost;
            let away = gap(mean(&late), center).min(200.0);
            let tail = if late.is_empty() {
                Vec::new()
            } else {
                // The first of them are near, the last far behind.
                let half = foresight::scaled(&reckon::force(&late), 0.5);
                vec![(away * 0.7, half.clone()), (away * 1.4, half)]
            };
            let all = Side { now: reckon::force(&group), later: tail, forts: 0.0 };
            beaten = bad(&foresight::play(&all, &foe));
            if !late.is_empty() && group.len() * 2 < front.len() {
                let head = Side { now: reckon::force(&group), ..Side::default() };
                early = bad(&foresight::play(&head, &foe));
            }
        }
        let owners: BTreeSet<aoe_sdk::PlayerId> = armed.iter().map(Unit::owner).collect();
        // Measured every eight seconds: with a new measure in each decision (the parent) no loss
        // was ever large enough to be seen.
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
            // Winning one fight is not enough when a third realm arrives, or when the host
            // has just lost a quarter of itself. Keep the survivors together at home.
            host.rally = turn.now + 45 * turn.hz;
            host.target = None;
            if let Some(victim) = host.victim.take() {
                self.war.feared.insert(victim, turn.now + 180 * turn.hz);
            }
            if !host.isle {
                self.war.retreat_until = turn.now + 30 * turn.hz;
            }
            let post = self.standable(world, toward(home, center, 12));
            self.march(turn, front, post, 8, false);
            host.mood = "rallying";
            eprintln!(
                "{}s host rallies: {} owners, worth {whole:.1} was {:.1}",
                world.seconds(),
                owners.len(),
                old.0
            );
            return center;
        }
        if early && !beaten {
            // A detached head falls back to its own tail. Clearing the whole host here used
            // to turn every retreat into a fresh trickle of small, doomed waves.
            let body = self.standable(world, mean(&late));
            self.march(turn, &group, body, 6, false);
            host.mood = "regrouping";
            return center;
        }
        if front.len() < few || beaten {
            if let Some(victim) = host.victim.take() {
                eprintln!(
                    "{}s retreat, {ours:.1} against {theirs:.1}, front {}",
                    world.seconds(),
                    front.len()
                );
                self.war.feared.insert(victim, turn.now + 400 * turn.hz);
            }
            host.target = None;
            if !host.isle {
                self.war.retreat_until = turn.now + 30 * turn.hz;
            }
            let post = self.standable(world, toward(home, center, 10));
            self.march(turn, front, post, 7, false);
            if front.len() < few {
                // Too few to be a host: they are the reserve again, and nobody waits for them.
                host.front.clear();
                host.rally = 0;
            } else {
                host.rally = turn.now + 45 * turn.hz;
            }
            host.mood = "retreat";
            return center;
        }

        // The head waits half a minute for the tail, then goes on for two minutes: those who are
        // behind keep walking after it, nobody is sent home.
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
        // many. (Forty Long Swordsmen went at one alone in r3_107-0: 38 fell, and with them the
        // lead of thirty Villagers that the early Castle Age had brought.)
        let bare_hands = if self.war.ramless { 36 } else { 75 };
        let strong =
            advanced && rams.len() >= 2 && group.len() >= 14 || group.len() >= bare_hands;
        let covered = rams.len() >= 2 || self.war.ramless;
        let forts: Vec<TileCoord> =
            self.known.values().filter(|k| fort(k.kind)).map(Known::center).collect();
        // Without rams nobody follows an enemy under the arrows of his fort.
        let mut close = close;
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
            let close = self
                .known
                .iter()
                .filter(|(id, k)| {
                    near(k.center(), center, 17)
                        && !matches!(k.kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
                        && !self.bad_target(**id)
                })
                .min_by_key(|(id, k)| (distance_squared(k.center(), center), **id))
                .map(|(id, k)| (*id, *k));
            target = close.or(target);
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
            let alone = k.kind == B::Castle && !rams.is_empty();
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
                let post = self.standable(world, toward(k.center(), center, 16));
                self.march(turn, &behind, post, 2, false);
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

    /// Gives every soldier the best unit to strike at. Spears go for riders, swords for bows,
    /// siege and spears; nobody crowds one victim. Returns who has a target.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        // For each enemy: worth to a sword, worth to a spear.
        let mut targets: Vec<(Unit, f64, f64)> = Vec::new();
        for e in enemies {
            if targets.len() >= 80 {
                break;
            }
            if self.bad_target(e.id()) {
                continue;
            }
            let p = self.profile(e.kind());
            let hurt = -2.0 * f64::from(1.0 - e.health());
            let (sword, spear) = if !e.is_military() {
                if e.kind() == UnitKind::Villager { (-3.0, -3.0) } else { (4.0, 4.0) }
            } else if p.rider {
                (-3.0, -9.0)
            } else if p.siege || p.ranged {
                (-5.0, -4.0)
            } else if p.line == UnitKind::Spearman {
                (-7.0, -4.0)
            } else {
                (-5.0, -4.0)
            };
            targets.push((*e, sword + hurt, spear + hurt));
        }
        if targets.is_empty() {
            return engaged;
        }
        let mut peel:BTreeMap<(i32,i32,i32,i32),Vec<Unit>>=BTreeMap::new();
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            let p = self.profile(u.kind());
            if p.siege {
                continue;
            }
            let bow=matches!(u.kind(),UnitKind::CavalryArcher|UnitKind::HeavyCavalryArcher);
            if bow || p.rider {
                let t=u.tile();
                if let Some((e,_,_))=targets.iter().filter(|(e,_,_)| {
                    let k=rules::unit_profile(e.kind());
                    e.is_military() && k.range<3 && !k.siege && (bow || k.line==UnitKind::Spearman)
                    && near(t,e.tile(),if bow {3}else{4})
                }).min_by_key(|(e,_,_)|distance_squared(e.tile(),t)){
                    let a=e.tile();
                    peel.entry((t.x.div_euclid(5),t.y.div_euclid(5),(t.x-a.x).signum(),(t.y-a.y).signum())).or_default().push(*u);
                    engaged.insert(u.id());
                    continue;
                }
            }
            let spears = p.line == UnitKind::Spearman;
            let best = targets
                .iter()
                .filter(|(e, _, _)| near(e.tile(), u.tile(), reach))
                .map(|(e, sword, spear)| {
                    let mut s = gap(e.tile(), u.tile()) + if spears { *spear } else { *sword };
                    if bow {
                        if near(u.tile(),e.tile(),5){s-=6.0;}
                        if rules::unit_profile(e.kind()).line==UnitKind::Spearman{s-=3.0;}
                    } else if p.rider && rules::unit_profile(e.kind()).range>=3{s-=7.0;}
                    if u.state.attack_target == Some(e.id()) {
                        s -= 2.5;
                    }
                    if load.get(&e.id()).copied().unwrap_or(0) >= 4 {
                        s += 4.5;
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
        let mut bands:Vec<_>=peel.into_iter().collect();
        bands.sort_by_key(|(_,v)|std::cmp::Reverse(v.len()));
        for ((_,_,dx,dy),band) in bands.into_iter().take(12){
            let t=mean(&band);
            let back=if dx==0 && dy==0 {toward(t,self.home.unwrap_or(t),5)}
                else {TileCoord::new(t.x+4*dx,t.y+4*dy)};
            let to=self.standable(turn.world,back);
            self.march(turn,&band,to,0,false);
        }
        for (target, units) in volleys.into_iter().take(14) {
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
            let wait = if u.idle() { 3 } else { 12 };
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
        let name = if host.isle { "search ashore" } else { "search" };
        if gathering || units.is_empty() || !self.due(name, turn.now, turn.hz) {
            return;
        }
        let world = turn.world;
        let mut spots = search_spots(world.map_size(), home);
        if host.isle {
            // The own shore first: places nearer to the beach before those across the map.
            spots.sort_by_key(|s| (distance_squared(*s, home), *s));
        }
        // On the first round only places nobody has seen: a town in seen country is known.
        while host.spot < spots.len() && world.visibility(spots[host.spot]) != Visibility::Unexplored
        {
            host.spot += 1;
        }
        let mut goal = spots[host.spot % spots.len()];
        if let Some((trail, at)) = self.war.trail.filter(|_| !host.isle) {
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
        if distance < 14 || turn.now > host.since + if host.isle { 30 } else { 100 } * turn.hz {
            host.spot += 1;
            if !host.isle {
                self.war.trail = None;
            }
            host.best = i64::MAX;
            host.since = 0;
            return;
        }
        let mut to = self.standable(world, goal);
        if world.land_known(center) && !world.land_reachable(center, to) {
            if !host.isle {
                self.bridge(turn, center, goal);
            }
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
        hands.retain(|v| {
            !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                && !self.sea.settlers.contains(&v.id())
        });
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

    /// The view window covers 128 tiles: the hosts in turn, home often, the ships, the rider or a
    /// seeker when nothing else is on.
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
        } else if let Some(at) = self.sea.eye(self.war.looking / 2).filter(|_| slot % 2 == 1) {
            at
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
