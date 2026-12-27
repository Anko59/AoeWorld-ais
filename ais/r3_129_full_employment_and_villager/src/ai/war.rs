//! One war at a time. The host goes for the realm our mix beats that is near, busy with somebody
//! else, or whose raid has just broken at our gate; it turns round as a whole when a second realm
//! attacks us, and that one is the next victim. Only a realm that outweighs everybody it has
//! counted opens a second front. Forts are stormed behind rams.
//! (Hosts, scouts, bridges and the hunt for the last men come from Counted Tide, r3_104.)
use super::counter::{Force, force};
use super::{Ai, Ask, Known, Turn, dangerous, gap, near, toward, trains};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind, UnitTask,
    Visibility, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Units in one group order.
const CHUNK: usize = 40;
const HOSTS: usize = 3;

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
    scout_goal: Option<(TileCoord, u64)>,
    rides: usize,
    /// This civilisation's scout takes no AutoScout: how far he has walked round the town.
    pub no_auto: bool,
    circled: usize,
    /// Soldiers who look for the last enemies one by one, with goal and patience.
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    /// The farthest place where an enemy unit was met while no building is known.
    trail: Option<(TileCoord, u64)>,
    /// Enemy Villagers seen lately: whose, where and when.
    prey: BTreeMap<EntityId, (u64, TileCoord, u64)>,
    /// All our soldiers, for the choice of a victim.
    strength: Force,
    /// This people has no rams: swords must do.
    pub ramless: bool,
    /// The last raid on a town: how strong, where, when. The view is not always at home.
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
            "launches {} seekers {} | {} |",
            self.launches,
            self.seekers.len(),
            hosts.join(" | ")
        )
    }

    /// Where the biggest host of at least `size` men stands.
    pub fn spearhead(&self, size: usize) -> Option<TileCoord> {
        self.hosts
            .iter()
            .filter(|h| h.front.len() >= size && h.victim.is_some())
            .max_by_key(|h| h.front.len())
            .and_then(|h| h.place)
    }

    pub fn victims(&self) -> Vec<u64> {
        self.hosts.iter().filter(|h| !h.front.is_empty()).filter_map(|h| h.victim).collect()
    }

    /// All our soldiers, the wounded for less.
    pub fn men(&self) -> f64 {
        self.strength.values().sum()
    }

    /// A realm became a friend: nobody marches at it any more.
    pub fn forgive(&mut self, owner: u64) {
        for host in self.hosts.iter_mut().filter(|h| h.victim == Some(owner)) {
            host.victim = None;
            host.target = None;
            host.anchor = None;
        }
        self.prey.retain(|_, (who, _, _)| *who != owner);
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

    /// Remembers whom the view showed: Villagers to hunt, soldiers for the ledger.
    fn watch(&mut self, turn: &Turn<'_>, soldiers: &[Unit], enemies: &[Unit]) {
        for e in enemies.iter().filter(|e| e.kind() == UnitKind::Villager) {
            let owner = self.owner_index(e.owner());
            self.war.prey.insert(e.id(), (owner, e.tile(), turn.now));
        }
        self.take_stock(turn, enemies);
        self.eavesdrop(turn, enemies);
        let (now, hz) = (turn.now, turn.hz);
        let dead = &self.fallen;
        self.war.prey.retain(|id, (_, tile, at)| {
            now < *at + 200 * hz
                && !dead.contains(id)
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 4)))
        });
        self.fallen.clear();
    }

    /// The army of one realm, or of the strongest one, as far as it was seen lately.
    pub fn foe_strength(&self, owner: Option<u64>) -> f64 {
        let mut sums: BTreeMap<u64, f64> = BTreeMap::new();
        for s in self.ledger.seen.values() {
            *sums.entry(s.owner).or_default() += s.worth;
        }
        match owner {
            Some(owner) => sums.get(&owner).copied().unwrap_or(0.0),
            None => sums.into_values().fold(0.0, f64::max),
        }
    }

    /// Strong enough for a second war: more than everybody we counted together, and nobody has
    /// come to our gates for a while.
    fn supreme(&mut self, turn: &Turn<'_>, soldiers: &[Unit]) -> bool {
        let mine = self.worth(soldiers);
        let all: f64 = self.ledger.seen.values().map(|s| s.worth).sum();
        mine > 160.0
            && mine > 1.3 * all
            && self.pact.raider.is_none_or(|(_, at)| turn.now > at + 150 * turn.hz)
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
        if spy.is_none() && soldiers.len() >= 12 && self.due("new spy", turn.now, 60 * turn.hz) {
            // Somebody always takes the dead Scout's place, a rider if there is one.
            let mut heirs: Vec<(bool, EntityId, Unit)> = Vec::new();
            for u in &soldiers {
                let p = self.profile(u.kind());
                if !p.siege {
                    heirs.push((!p.rider, u.id(), *u));
                }
            }
            spy = heirs.into_iter().min_by_key(|h| (h.0, h.1)).map(|h| h.2);
            self.war.spy = spy.map(|u| u.id());
        }
        soldiers.retain(|u| Some(u.id()) != self.war.spy && u.kind() != UnitKind::Scout);
        let mut enemies = world.visible_enemies();
        enemies.retain(|e| !self.profile(e.kind()).naval);
        self.watch(turn, &soldiers, &enemies);
        self.war.strength = force(&soldiers);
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

        // --- Home: whoever is near any of my buildings gets fought, but nobody runs under the
        // arrows of an enemy fort for a camp that stands beside it.
        let forts: Vec<TileCoord> =
            self.known.values().filter(|k| fort(k.kind)).map(Known::center).collect();
        let holdings: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .map(|b| b.center())
            .filter(|c| near(*c, home, 70) && !near(*c, home, 24))
            .filter(|c| !forts.iter().any(|f| near(*f, *c, 14)))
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
        // Who sent them? He is at war with us now, and his town is empty when they are dead.
        let mut senders: BTreeMap<u64, f64> = BTreeMap::new();
        for e in &armed {
            let owner = self.owner_index(e.owner());
            *senders.entry(owner).or_default() += self.profile(e.kind()).worth;
        }
        if let Some((owner, worth)) = senders.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))
            && worth >= 4.0
        {
            self.pact.raider = Some((owner, turn.now));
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
        // A counter raid on the town calls EVERY host home, even when it comes from the host's
        // own victim. Otherwise the army wins in the field while the same realm razes its base.
        let inside = armed.iter().filter(|e| near(e.tile(), base, 16)).count();
        if danger > 6.0 && danger > self.worth(&reserve) * 0.9 && inside >= 3 {
            self.war.retreat_until = self.war.retreat_until.max(turn.now + 25 * turn.hz);
            for i in 0..HOSTS {
                if fronts[i].is_empty() {
                    continue;
                }
                for u in fronts[i].drain(..) {
                    self.war.sent.remove(&u.id());
                    reserve.push(u);
                }
                self.war.hosts[i].front.clear();
                self.war.hosts[i].victim = None;
                self.war.hosts[i].place = None;
                self.war.hosts[i].mood = "recalled";
            }
        }
        let coming = self.worth(&reserve);
        // Never two enemies at once: a second realm at the gate that the guard cannot hold ends
        // the war abroad, and he who sent it is the next victim.
        if danger > 14.0
            && coming < danger * 1.1 + 3.0
            && let Some((foe, _)) = self.pact.raider.filter(|r| turn.now < r.1 + 20 * turn.hz)
            && self.war.hosts.iter().any(|h| !h.front.is_empty() && h.victim != Some(foe))
            && self.due("one front", turn.now, 240 * turn.hz)
        {
            eprintln!("{}s second enemy {foe} at the gate: all home", world.seconds());
            for h in &mut self.war.hosts {
                if !h.front.is_empty() && h.victim != Some(foe) {
                    h.victim = Some(foe);
                    h.heart = turn.now;
                    h.target = None;
                    h.anchor = None;
                    h.rally = turn.now + 40 * turn.hz;
                }
            }
        }
        // Relief: only the strength that is missing comes back, from the nearest host.
        if danger > 4.0 && coming < danger * 1.1 + 3.0 && self.due("relieve", turn.now, 12 * turn.hz)
        {
            let nearest = (0..HOSTS)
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
                    self.war.hosts[i].measure = (0.0, turn.now);
                }
            }
        }
        let quiet = danger < 3.0;
        // --- Whoever was trained nearer to a host than to the town walks straight to it.
        if quiet && turn.now >= self.war.retreat_until {
            let places: Vec<(usize, TileCoord)> = (0..HOSTS)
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
        // Those at the end of the list march: the rams always, the guard stays.
        present.sort_by_key(|u| (self.profile(u.kind()).siege, u.id()));
        let guard = self.worth(&present);
        if !reserve.is_empty() {
            let outside = self.ledger.around(raid, 24, turn.now.saturating_sub(14 * turn.hz));
            let odds = self.book.odds(&force(&reserve), &outside);
            self.defend(turn, base, &reserve, &raiders, alarm.map(|a| a.1), odds < 0.8);
        }

        // --- Launch and reinforce: one host, one victim. More only for the strongest of all.
        let age = world.economy().map(|e| e.age());
        let advanced = matches!(age, Some(Age::Castle | Age::Imperial));
        let ready = turn.now >= self.war.retreat_until
            && quiet
            && self.war.hosts.iter().all(|h| h.rally <= turn.now);
        let marching: Vec<usize> = (0..HOSTS).filter(|i| !fronts[*i].is_empty()).collect();
        let taken: Vec<u64> = marching.iter().filter_map(|i| self.war.hosts[*i].victim).collect();
        if marching.is_empty() {
            // Every later host is larger, and the odds against the victim's counted army must
            // be good.
            let need = 38.0 + 14.0 * f64::from(self.war.launches.min(6));
            if advanced && ready && guard > need.min(60.0) {
                let late = world.seconds() > 3300 && guard > 60.0;
                let victim = self.next_victim(turn, base, home, &[]);
                let foe = victim.map_or_else(Force::new, |v| self.ledger.army(v, turn.now, turn.hz));
                let stay = guard_of(present.len());
                let odds = self.book.odds(&force(present.iter().skip(stay)), &foe);
                let mut rams = 0;
                for u in &present {
                    rams += usize::from(self.profile(u.kind()).siege);
                }
                let armed = rams >= 2 || self.war.ramless || guard > need * 1.5;
                // Into the back of somebody who is fighting another a smaller host will do.
                let busy =
                    victim.is_some_and(|v| self.pact.opening(v, turn.now, turn.hz) >= 40.0);
                let need = if busy { need * 0.8 } else { need };
                if victim.is_some() && (guard > need || late) && odds > 1.2 && armed {
                    self.launch(turn, 0, base, home, &present, &taken);
                }
            }
        } else if let Some(free) = (0..HOSTS).find(|i| fronts[*i].is_empty())
            && marching.iter().all(|i| fronts[*i].len() >= 80)
            && self.supreme(turn, &soldiers)
            && self.next_victim(turn, base, home, &taken).is_some_and(|v| !taken.contains(&v))
        {
            if ready && guard > 110.0 {
                self.launch(turn, free, base, home, &present, &taken);
            }
        } else if ready {
            // No pause: every full company follows, and rams with half a company.
            let stay = if advanced { (soldiers.len() / 3).clamp(12, 50) } else { 8 };
            let mut rams = 0;
            for u in &present {
                rams += usize::from(self.profile(u.kind()).siege);
            }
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

    fn launch(
        &mut self,
        turn: &Turn<'_>,
        i: usize,
        from: TileCoord,
        home: TileCoord,
        units: &[Unit],
        taken: &[u64],
    ) {
        self.war.launches += 1;
        let victim = self.next_victim(turn, from, home, taken);
        // A growing guard always stays with the fields.
        let stay = guard_of(units.len());
        self.war.hosts[i] = Host {
            front: units.iter().skip(stay).map(|u| u.id()).collect(),
            victim,
            heart: turn.now,
            mood: "leaving",
            ..Host::default()
        };
        eprintln!(
            "{}s host {i} marches with {} at {victim:?}, {}",
            turn.world.seconds(),
            units.len().saturating_sub(stay),
            self.pact.describe()
        );
    }

    /// The reserve: together under the arrows when outmatched, out in the fields otherwise.
    /// Whoever is far away walks home in every case.
    fn defend(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        reserve: &[Unit],
        raiders: &[Unit],
        alarm: Option<TileCoord>,
        outmatched: bool,
    ) {
        let world = turn.world;
        let (engaged, at, fight) = if let Some(alarm) = alarm.filter(|_| outmatched) {
            let close: Vec<Unit> =
                raiders.iter().filter(|e| near(e.tile(), home, 11)).copied().collect();
            (self.fight(turn, reserve, &close, 10), toward(home, alarm, 4), false)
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
            .filter(|(id, k)| trains(k.kind) && !self.bad_target(**id))
            .map(|(_, k)| k.owner)
            .collect();
        let blind = rivals.is_empty();
        // The next victim is looked for while the last ones still fall. The roll call says who is
        // still out there; the view of an AI lists only friends and offers.
        let ahead = !blind && self.unmet() > 0 && rivals.len() < 3 && soldiers.len() >= 24;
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

    /// Whom to attack: near, able to train, reachable, not feared, not another host's, with an
    /// army that ours is the answer to, and best of all in trouble with somebody else.
    fn next_victim(
        &mut self,
        turn: &Turn<'_>,
        from: TileCoord,
        home: TileCoord,
        taken: &[u64],
    ) -> Option<u64> {
        let mut burden: BTreeMap<u64, f64> = BTreeMap::new();
        for k in self.known.values().filter(|k| k.kind == B::Castle) {
            *burden.entry(k.owner).or_default() += 22.0;
        }
        let mut heads: BTreeMap<u64, f64> = BTreeMap::new();
        for (_, k) in
            self.known.iter().filter(|(id, k)| trains(k.kind) && !self.bad_target(**id))
        {
            let score = gap(k.center(), from) + 0.5 * gap(k.center(), home);
            let entry = heads.entry(k.owner).or_insert(score);
            *entry = entry.min(score);
        }
        let mut best: Option<(f64, u64)> = None;
        for (owner, near_by) in heads {
            let army = self.ledger.army(owner, turn.now, turn.hz);
            let odds = self.book.odds(&self.war.strength, &army);
            let mut score = near_by
                + (burden.get(&owner).copied().unwrap_or(0.0) + 70.0 / odds.max(0.2)).min(200.0)
                - self.pact.opening(owner, turn.now, turn.hz);
            if self.war.feared.get(&owner).is_some_and(|until| *until > turn.now) {
                score += 260.0;
            }
            if taken.contains(&owner) {
                score += 400.0;
            }
            if best.is_none_or(|(least, _)| score < least) {
                best = Some((score, owner));
            }
        }
        best.map(|(_, owner)| owner)
    }

    /// The realm under attack stays the same until it can train nobody and its people are gone.
    fn keep_victim(
        &mut self,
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

    /// The victim's next building: what trains units long before houses. Without rams the host
    /// burns what lies outside the arrows of his forts, and a great host without rams at least
    /// what no Castle covers: one Castle once shot two hundred Pikemen.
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
                    // Who destroys the last one inherits the whole realm as soon as fewer than
                    // five of its soldiers live.
                    B::TownCenter => -45,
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
        let mut rams: Vec<Unit> = Vec::new();
        for u in &group {
            if self.profile(u.kind()).siege {
                rams.push(*u);
            }
        }
        // The matchup: everybody counted near here in the last seconds, whether or not the view
        // is on them now, and the bowmen that a fort in reach is worth. Rams soon silence it.
        let mut theirs =
            self.ledger.around(center, spread + 5, turn.now.saturating_sub(8 * turn.hz));
        let arrows = self
            .known
            .values()
            .filter(|k| fort(k.kind) && near(k.center(), center, 11))
            .count() as f64;
        let foes: f64 = theirs.values().sum();
        if arrows > 0.0 && foes > 0.0 {
            *theirs.entry(UnitKind::Crossbowman).or_default() +=
                arrows * if rams.len() >= 2 { 3.0 } else { 7.0 };
        }
        let whole = force(front);
        let odds = self.book.odds(&whole, &theirs);
        let here = self.book.odds(&force(&group), &theirs);
        let few = if advanced { 7 } else { 3 };
        let beaten = foes > 6.0 && odds < 0.85;
        let old = host.measure;
        let now_worth = self.worth(front);
        let mut bloody = false;
        if old.1 + 6 * turn.hz <= turn.now {
            bloody = old.0 > 20.0 && now_worth < old.0 * 0.75 && odds < 1.5 && foes > 3.0;
            host.measure = (now_worth, turn.now);
        }
        if bloody && !beaten {
            // The host has just lost a quarter of itself: the survivors stay together.
            host.rally = turn.now + 45 * turn.hz;
            host.target = None;
            if let Some(victim) = host.victim.take() {
                self.war.feared.insert(victim, turn.now + 180 * turn.hz);
            }
            self.war.retreat_until = turn.now + 30 * turn.hz;
            let post = self.standable(world, toward(home, center, 12));
            self.march(turn, front, post, 8, false);
            host.mood = "rallying";
            eprintln!(
                "{}s host rallies: worth {now_worth:.1} was {:.1}, odds {odds:.2}",
                world.seconds(),
                old.0
            );
            return center;
        }
        if foes > 6.0 && here < 0.85 && !beaten && late.len() * 2 > front.len() {
            // A detached head falls back to its own tail.
            let body = self.standable(world, mean(&late));
            self.march(turn, &group, body, 6, false);
            host.mood = "regrouping";
            return center;
        }
        if front.len() < few || beaten {
            eprintln!(
                "{}s retreat, odds {odds:.2} against {foes:.0}, front {}",
                world.seconds(),
                front.len()
            );
            if let Some(victim) = host.victim.take() {
                self.war.feared.insert(victim, turn.now + 400 * turn.hz);
            }
            host.target = None;
            self.war.retreat_until = turn.now + 30 * turn.hz;
            let post = self.standable(world, toward(home, center, 10));
            self.march(turn, front, post, 7, false);
            host.mood = "retreat";
            if front.len() < few {
                // Too few to be a host: they belong to the guard again.
                host.front.clear();
            } else {
                host.rally = turn.now + 45 * turn.hz;
            }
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

        // Rams take a Town Center apart under the arrows; swords without them only when they
        // are many.
        let bare_hands = if self.war.ramless { 36 } else { 70 };
        let strong =
            advanced && rams.len() >= 2 && group.len() >= 14 || group.len() >= bare_hands;
        // Without rams nobody follows an enemy under the arrows of his fort.
        let mut close = close;
        if !strong {
            let forts: Vec<TileCoord> =
                self.known.values().filter(|k| fort(k.kind)).map(Known::center).collect();
            close.retain(|e| !forts.iter().any(|f| near(*f, e.tile(), 9)));
        }
        let engaged = self.fight(turn, &group, &close, 12);
        let mut free: Vec<Unit> =
            group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();

        let covered = rams.len() >= 2 || self.war.ramless;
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
        let shooters: Vec<TileCoord> =
            self.known.values().filter(|k| fort(k.kind)).map(Known::center).collect();
        let game = self
            .war
            .prey
            .values()
            .filter(|(owner, t, _)| near(*t, center, reach) || (!heart && Some(*owner) == victim))
            .filter(|(_, t, _)| !shooters.iter().any(|s| near(*s, *t, 9)))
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
                // Only the town itself is left: the band waits outside its arrows for the rams.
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
            let led = !storm || rams.iter().any(|u| near(u.tile(), k.center(), 7));
            let mut hands = Vec::new();
            let mut behind = Vec::new();
            for u in &free {
                let p = self.profile(u.kind());
                if !p.siege && ((storm && !led) || (p.ranged && fort(k.kind))) {
                    behind.push(*u);
                } else if u.state.attack_target != Some(id)
                    && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                {
                    hands.push(u.id());
                }
            }
            // Rams never stop hitting the building.
            for u in &rams {
                if u.state.attack_target != Some(id) && !hands.contains(&u.id()) && u.idle() {
                    hands.push(u.id());
                }
            }
            self.strike(turn, hands, id, true);
            if !behind.is_empty() {
                let post = self.standable(world, toward(k.center(), center, 13));
                self.march(turn, &behind, post, 5, true);
            }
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
            let side = if fort(k.kind) { 12 } else { k.area.width().max(k.area.height()) / 2 + 3 };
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

    /// Gives every soldier the unit he counters best among those near him; nobody crowds one
    /// victim. Returns who has a target.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let targets: Vec<Unit> =
            enemies.iter().filter(|e| !self.bad_target(e.id())).take(80).copied().collect();
        if targets.is_empty() {
            return engaged;
        }
        // For each kind of ours what each target is worth to it.
        let mut tastes: BTreeMap<UnitKind, Vec<f64>> = BTreeMap::new();
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            let kind = u.kind();
            if self.profile(kind).siege {
                continue;
            }
            if !tastes.contains_key(&kind) {
                let mut list = Vec::with_capacity(targets.len());
                let price = self.book.stat(kind).price;
                for e in &targets {
                    let hurt = -2.0 * f64::from(1.0 - e.health());
                    let base = if e.kind() == UnitKind::Villager {
                        -3.0
                    } else if !e.is_military() {
                        4.0
                    } else if self.profile(e.kind()).siege {
                        -5.0
                    } else {
                        let gain = self.book.stat(e.kind()).price / price;
                        -4.2 * (self.book.edge(kind, e.kind()) * gain).clamp(0.5, 2.3)
                    };
                    list.push(base + hurt);
                }
                tastes.insert(kind, list);
            }
            let taste = &tastes[&kind];
            let best = targets
                .iter()
                .zip(taste)
                .filter(|(e, _)| near(e.tile(), u.tile(), reach))
                .map(|(e, taste)| {
                    let mut s = gap(e.tile(), u.tile()) + taste;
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
        for (target, units) in volleys.into_iter().take(22) {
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
            // FormationMove with attack_move is a standing order. Refresh a walking host only
            // when its goal really changes; idle men still get a prompt new order.
            let wait = if u.idle() { 5 } else { 60 };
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

    /// The realm whose count is oldest, and a place just outside the arrows of its town.
    fn visit(&mut self, turn: &Turn<'_>, from: TileCoord, home: TileCoord) -> Option<TileCoord> {
        let mut stale: BTreeMap<u64, (i64, TileCoord)> = BTreeMap::new();
        for k in self.known.values().filter(|k| trains(k.kind) && near(k.center(), home, 170)) {
            let last = self.ledger.visited.get(&k.owner).copied().unwrap_or(0);
            if last > 0 && turn.now < last + 200 * turn.hz {
                continue;
            }
            let score = gap(k.center(), from) as i64 + gap(k.center(), home) as i64;
            let entry = stale.entry(k.owner).or_insert((score, k.center()));
            if score < entry.0 {
                *entry = (score, k.center());
            }
        }
        let (owner, (_, town)) = stale.into_iter().min_by_key(|(owner, s)| (s.0, *owner))?;
        self.ledger.visited.insert(owner, turn.now.max(1));
        let post = self.standable(turn.world, toward(town, from, 13));
        let open = !turn.world.land_known(from) || turn.world.land_reachable(from, post);
        open.then_some(post)
    }

    /// The rider circles the town for sheep, then goes in turn to unseen country and to rivals
    /// whose soldiers want counting again.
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
        self.war.rides += 1;
        if self.known.is_empty() && world.visibility(far) == Visibility::Unexplored {
            goal = world
                .land_frontier(at, far)
                .map(|edge| self.standable(world, edge))
                .filter(|edge| !near(*edge, at, 3));
        } else if world.seconds() > 600 && self.war.rides % 3 != 0 {
            goal = self.visit(turn, at, home);
        }
        if let Some(to) = goal.or_else(|| self.unseen(turn, at)) {
            self.war.scout_goal = Some((to, turn.now + 60 * turn.hz));
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
        }
    }

    /// The view window covers 128 tiles: the hosts in turn, home often, the rider once in each
    /// round because soldiers are only counted in the view, a seeker when nothing else is on.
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
        let early = turn.world.seconds() <= 100;
        let tile = if slot % 4 == 0 || (hit && slot % 2 == 0) {
            home
        } else if slot == 3 && !early && spy.is_some() {
            spy.unwrap_or(home)
        } else if let Some(at) = seeker {
            at
        } else if !fields.is_empty() {
            fields[(self.war.looking / 2) % fields.len()]
        } else if hit || early {
            home
        } else {
            spy.unwrap_or(home)
        };
        turn.orders.focus_view(Some(tile));
    }
}

/// How many of a launching army stay with the fields.
fn guard_of(men: usize) -> usize {
    (men / 3).clamp(10, 60)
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
