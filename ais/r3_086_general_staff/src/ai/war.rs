//! The war the staff does not lead: the home guard of veterans, the watch over rivals, the scout,
//! bridges, and a marching host of veterans when there are more than the towns need or when no
//! General can be had. (Mechanics from Harvest Ledger r2_024.)
use super::{Ai, Ask, Known, Turn, dangerous, gap, near, toward};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind, UnitTask,
    Visibility, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Units in one group order.
const CHUNK: usize = 40;
const HOSTS: usize = 2;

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
pub struct Host {
    pub front: BTreeSet<EntityId>,
    pub victim: Option<u64>,
    pub target: Option<EntityId>,
    /// When a building that keeps the victim alive was last known.
    pub heart: u64,
    /// The target, the best distance to it so far, and since when.
    pub anchor: Option<(EntityId, i64, u64)>,
    /// Until when it breaks any building close by.
    pub storm: u64,
    /// Since when it waits for stragglers.
    pub waiting: Option<u64>,
    pub place: Option<TileCoord>,
    pub mood: &'static str,
}

#[derive(Default)]
pub struct War {
    pub hosts: [Host; HOSTS],
    launches: u32,
    retreat_until: u64,
    /// Realms that beat or stopped an army: until when another victim is preferred.
    pub feared: BTreeMap<u64, u64>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    /// The rider who looks for enemies; never part of the army.
    spy: Option<EntityId>,
    scout_goal: Option<(TileCoord, u64)>,
    /// This civilisation's scout takes no AutoScout: how far he has walked round the town.
    pub no_auto: bool,
    circled: usize,
    /// Soldiers who look for the last enemies one by one, with goal and patience.
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    /// Enemy Villagers seen lately: whose, where and when.
    pub prey: BTreeMap<EntityId, (u64, TileCoord, u64)>,
    /// Enemy soldiers seen lately: whose, when, worth, kind.
    foes: BTreeMap<EntityId, (u64, u64, f64, UnitKind)>,
    /// The last raid on a town: how strong, where, when. The view is not always at home.
    pub alarm: Option<(f64, TileCoord, u64)>,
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
            "launches {} seekers {} {}",
            self.launches,
            self.seekers.len(),
            hosts.join(" | ")
        )
    }
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::GuardTower | B::Keep)
}

/// What keeps a realm in the game.
pub fn trains(kind: B) -> bool {
    matches!(
        kind,
        B::TownCenter
            | B::Barracks
            | B::ArcheryRange
            | B::Stable
            | B::SiegeWorkshop
            | B::Castle
            | B::Dock
            | B::Monastery
            | B::Market
            | B::Wonder
    )
}

pub fn mean(units: &[Unit]) -> TileCoord {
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
            // A Knight rides down more Archers than his price says; a ram fights nobody.
            let edge = if p.siege {
                0.3
            } else if rider && price > 90 {
                1.8
            } else {
                1.0
            };
            let worth = if price > 0 { f64::from(price) / 70.0 * edge } else { 1.0 };
            Profile {
                line: p.line,
                siege: p.siege,
                naval: p.naval,
                // The table says 1 for every blade.
                ranged: p.range >= 3,
                rider,
                // A General's price is his office, not his sword.
                worth: worth.min(6.0),
            }
        })
    }

    pub(super) fn worth(&mut self, units: &[Unit]) -> f64 {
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
                let worth = self.profile(e.kind()).worth;
                self.war.foes.insert(e.id(), (owner, turn.now, worth, e.kind()));
            }
        }
        let (now, hz) = (turn.now, turn.hz);
        let dead = &self.fallen;
        self.war.foes.retain(|id, f| now < f.1 + 240 * hz && !dead.contains(id));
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
        let (mut riders, mut bows, mut blades) = (0, 0, 0);
        for kind in kinds {
            let p = self.profile(kind);
            if p.rider {
                riders += 1;
            } else if p.ranged && !p.siege {
                bows += 1;
            } else if !p.siege {
                blades += 1;
            }
        }
        (riders, bows, blades)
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
            .filter(|u| u.alive() && (u.is_military() || u.kind() == rider))
            .collect();
        soldiers.retain(|u| !self.profile(u.kind()).naval && u.kind() != UnitKind::General);
        if world.seconds() < 60 && self.war.spy.is_none() {
            self.war.spy = soldiers.iter().find(|u| u.kind() == rider).map(Unit::id);
        }
        let mut spy = soldiers.iter().find(|u| Some(u.id()) == self.war.spy).copied();
        if spy.is_none() && soldiers.len() >= 12 && self.known.len() < 60 {
            // One soldier takes the dead Scout's place.
            spy = soldiers
                .iter()
                .find(|u| u.commanded_by().is_none() && !self.profile(u.kind()).siege)
                .copied();
            self.war.spy = spy.map(|u| u.id());
        }
        soldiers.retain(|u| Some(u.id()) != self.war.spy && u.kind() != UnitKind::Scout);
        let mut enemies = world.visible_enemies();
        enemies.retain(|e| e.alive() && !self.profile(e.kind()).naval);
        self.watch(turn, &soldiers, &enemies);
        if let Some(spy) = spy {
            self.scout(turn, home, spy);
        }

        // --- Who belongs to a General is his; everybody else is the guard or waits for one.
        let mut armies: BTreeMap<EntityId, Vec<Unit>> = BTreeMap::new();
        let officers: BTreeSet<EntityId> =
            world.my_units(Some(UnitKind::General)).iter().map(Unit::id).collect();
        soldiers.retain(|u| match u.commanded_by() {
            Some(g) if officers.contains(&g) => {
                armies.entry(g).or_default().push(*u);
                false
            }
            _ => true,
        });
        let seeker = self.seek(turn, home, &soldiers);
        soldiers.retain(|u| !self.war.seekers.contains_key(&u.id()));
        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.staff.sworn.retain(|id| alive.contains(id));
        self.war.sent.retain(|id, _| alive.contains(id));
        self.war.feared.retain(|_, until| *until > turn.now);
        let mut fronts: [Vec<Unit>; HOSTS] = Default::default();
        for (host, front) in self.war.hosts.iter_mut().zip(fronts.iter_mut()) {
            host.front.retain(|id| alive.contains(id));
            front.extend(soldiers.iter().filter(|u| host.front.contains(&u.id())));
        }
        let reserve: Vec<Unit> = soldiers
            .iter()
            .filter(|u| !self.war.hosts.iter().any(|h| h.front.contains(&u.id())))
            .copied()
            .collect();
        // Without a Castle for too long there will be no General: then everybody is a veteran.
        let hopeless = officers.is_empty()
            && (world.civilisation().is_some_and(|c| !c.building_available(B::Castle))
                || (world.seconds() > 3600
                    && world.my_complete_buildings(Some(B::Castle)).is_empty()));
        let (veterans, recruits): (Vec<Unit>, Vec<Unit>) = reserve
            .iter()
            .copied()
            .partition(|u| hopeless || self.staff.sworn.contains(&u.id()));
        let muster = self.staff.muster.unwrap_or(home);
        self.staff.pool = recruits.iter().filter(|u| near(u.tile(), muster, 20)).count();

        // --- Home: whoever is near any of my buildings gets fought. A lone camp far away is not
        // worth the guard.
        let holdings: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .filter(|b| near(b.center(), home, if b.kind() == B::TownCenter { 90 } else { 60 }))
            .map(|b| b.center())
            .collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), home, 28) || holdings.iter().any(|t| near(e.tile(), *t, 11)))
            .take(120)
            .copied()
            .collect();
        let armed: Vec<Unit> =
            raiders.iter().filter(|e| dangerous(world, e)).copied().collect();
        let seen = self.worth(&armed);
        if seen > 0.0 {
            // The raid nearest to home counts; a mean of two raids is a place where nobody is.
            let first = armed
                .iter()
                .map(Unit::tile)
                .min_by_key(|t| (distance_squared(*t, home), *t))
                .unwrap_or(home);
            let group: Vec<Unit> =
                armed.iter().filter(|e| near(e.tile(), first, 24)).copied().collect();
            self.war.alarm = Some((self.worth(&group), first, turn.now));
        }
        // What was at the gate a moment ago still is, also when the view is elsewhere.
        let alarm = self.war.alarm.filter(|(_, _, at)| turn.now < at + 14 * turn.hz);
        let danger = alarm.map_or(0.0, |a| a.0);
        let present: Vec<Unit> =
            veterans.iter().filter(|u| near(u.tile(), home, 55)).copied().collect();
        let guard = self.worth(&present);
        // Recruits stay unsworn while the veterans or a General at home can do it.
        let army_home: f64 = {
            let near_home: Vec<Unit> = armies
                .values()
                .flatten()
                .filter(|u| alarm.is_some_and(|a| near(u.tile(), a.1, 50)))
                .copied()
                .collect();
            self.worth(&near_home)
        };
        let muster_all = danger > 0.0 && guard + army_home < danger * 1.5 + 3.0;
        // Only as many recruits as the raid needs: each one ordered by hand is lost to the staff.
        let mut line = veterans.clone();
        if muster_all {
            let gate = alarm.map_or(home, |a| a.1);
            let mut near_by = recruits.clone();
            near_by.sort_by_key(|u| (distance_squared(u.tile(), gate), u.id()));
            let mut sum = guard + army_home;
            for u in near_by {
                if sum >= danger * 1.7 + 2.0 {
                    break;
                }
                sum += self.worth(&[u]);
                line.push(u);
            }
        }
        let line: &[Unit] = &line;
        let strength = self.worth(line);
        if danger > strength * 1.1 + army_home + 5.0 {
            let nearest = (0..HOSTS)
                .filter(|i| !fronts[*i].is_empty())
                .map(|i| (gap(mean(&fronts[i]), home), i))
                .filter(|(far, _)| *far < 80.0 || danger > 14.0)
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, i)) = nearest {
                self.war.hosts[i] = Host { mood: "recalled", ..Host::default() };
                for u in &fronts[i] {
                    self.war.sent.remove(&u.id());
                }
                fronts[i].clear();
            }
        }
        if !line.is_empty() {
            let close: Vec<Unit> =
                line.iter().filter(|u| near(u.tile(), home, 95)).copied().collect();
            let force = self.worth(&close) + army_home;
            self.defend(turn, home, line, &raiders, alarm.map(|a| a.1), force, danger);
        }
        self.direct(turn, home, armies, &enemies, alarm, strength);

        // --- Veterans beyond the guard march too.
        let age = world.economy().map(|e| e.age());
        let advanced = matches!(age, Some(Age::Castle | Age::Imperial));
        let ready = turn.now >= self.war.retreat_until && danger < 3.0;
        let marching: Vec<usize> = (0..HOSTS).filter(|i| !fronts[*i].is_empty()).collect();
        let taken: Vec<u64> = self
            .war
            .hosts
            .iter()
            .filter_map(|h| h.victim)
            .chain(self.staff.officers.values().filter_map(|c| c.front.victim))
            .collect();
        // With Generals in the field the veterans are the guard first.
        let stay = if hopeless { 8 } else { 24 };
        if let Some(free) = (0..HOSTS).find(|i| fronts[*i].is_empty())
            && ready
            && present.len() > stay
        {
            let need = (if hopeless { 42.0 } else { 80.0 })
                + 16.0 * f64::from(self.war.launches.min(6));
            let foe = self
                .next_victim(turn, home, home, &taken)
                .map_or(0.0, |v| self.foe_strength(Some(v)));
            let rams = present.iter().filter(|u| self.profile(u.kind()).siege).count();
            if ((advanced && guard > need && rams >= 2) || guard > 1.6 * need)
                && guard > 1.2 * foe
                && marching.iter().all(|i| fronts[*i].len() >= 40)
            {
                self.launch(turn, free, home, &present, &taken, stay);
            }
        }

        for i in 0..HOSTS {
            if !fronts[i].is_empty() {
                let mut host = std::mem::take(&mut self.war.hosts[i]);
                let others: Vec<u64> = self.war.hosts.iter().filter_map(|h| h.victim).collect();
                let place = self.campaign(turn, home, &mut host, &others, &fronts[i], &enemies);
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
        home: TileCoord,
        units: &[Unit],
        taken: &[u64],
        stay: usize,
    ) {
        self.war.launches += 1;
        let victim = self.next_victim(turn, home, home, taken);
        self.war.hosts[i] = Host {
            front: units.iter().skip(stay).map(|u| u.id()).collect(),
            victim,
            heart: turn.now,
            mood: "leaving",
            ..Host::default()
        };
        eprintln!(
            "{}s veterans {i} march with {} at {victim:?}",
            turn.world.seconds(),
            units.len() - stay
        );
    }

    /// The guard: together under the arrows against more, out in the fields against fewer.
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
    /// visits them in turn.
    fn seek(&mut self, turn: &mut Turn<'_>, home: TileCoord, soldiers: &[Unit]) -> Option<TileCoord> {
        let total = soldiers.len() + self.staff.officers.len() * 40;
        if !self.blind() || turn.world.seconds() < 1500 || total < 24 {
            self.war.seekers.clear();
            return None;
        }
        self.war.seekers.retain(|id, _| soldiers.iter().any(|u| u.id() == *id));
        // Riders are the fastest eyes.
        let mut eyes: Vec<(bool, EntityId, TileCoord)> = Vec::new();
        for u in soldiers {
            let p = self.profile(u.kind());
            if !p.siege && !self.war.seekers.contains_key(&u.id()) {
                eyes.push((!p.rider, u.id(), u.tile()));
            }
        }
        eyes.sort();
        let wanted = (soldiers.len() / 8).clamp(3, 10);
        for (_, id, _) in eyes {
            if self.war.seekers.len() >= wanted {
                break;
            }
            for host in &mut self.war.hosts {
                host.front.remove(&id);
            }
            self.war.seekers.insert(id, (home, 0));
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
                self.staff.sworn.insert(id);
                self.send(turn, Order::Move { unit: id, to }, Ask::Goal(to));
            }
        }
        // Somebody stood at each of these banks by now, so the far side is explored.
        if self.war.shores.len() > 4 {
            let (edge, tile) = self.war.shores[0];
            if self.timers.get("bridge").is_none_or(|t| *t <= turn.now) {
                self.war.shores.remove(0);
                self.bridge(turn, edge, tile);
            }
        }
        let glance = turn.world.seconds() as usize / 3;
        if glance % 4 == 3 || seen.is_empty() { None } else { Some(seen[glance % seen.len()]) }
    }

    /// The nearest thing to conquer, seen from `from`.
    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| !harmless(k.kind))
            .map(Known::center)
            .min_by_key(|c| (distance_squared(*c, from), *c))
    }

    /// Whom to attack: near, able to train, weak, reachable, not feared, not another front's.
    pub(super) fn next_victim(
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
                // Two armies against one realm are better than one that walks across the map.
                score += 70.0 * taken.iter().filter(|t| **t == owner).count() as f64;
                (score, owner)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, owner)| owner)
    }

    /// The realm under attack stays the same until it can train nobody and its people are gone.
    pub(super) fn keep_victim(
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

    /// The victim's next building: what trains units long before houses.
    pub(super) fn choose(
        &self,
        host: &Host,
        from: TileCoord,
        strong: bool,
    ) -> Option<(EntityId, Known)> {
        let shooters: Vec<TileCoord> = if strong {
            Vec::new()
        } else {
            self.known.values().filter(|k| fort(k.kind)).map(Known::center).collect()
        };
        self.known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == host.victim && !harmless(k.kind) && !self.bad_target(**id)
            })
            .filter(|(_, k)| !shooters.iter().any(|s| near(*s, k.center(), 11)))
            .min_by_key(|(id, k)| {
                let mut score = gap(k.center(), from) as i64;
                score += match k.kind {
                    B::TownCenter => -20,
                    B::Castle => 20,
                    B::Dock => 25,
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -6,
                    B::Monastery | B::Market | B::Wonder => 6,
                    B::House => 90,
                    _ => 60,
                };
                if host.target == Some(**id) {
                    score -= 10;
                }
                (score, **id)
            })
            .map(|(id, k)| (*id, *k))
    }

    /// Everything a marching host of veterans does. Returns where it is.
    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        host: &mut Host,
        others: &[u64],
        front: &[Unit],
        enemies: &[Unit],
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
        let center = group
            .iter()
            .min_by_key(|u| (distance_squared(middle, u.tile()), u.id()))
            .map_or(leader, Unit::tile);

        let close: Vec<Unit> =
            enemies.iter().filter(|e| near(e.tile(), center, spread + 1)).copied().collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let theirs = self.worth(&armed);
        let ours = self.worth(&group);
        let late_worth = self.worth(&late);
        if front.len() < 7 || (theirs > 6.0 && (ours + late_worth * 0.5) < 0.65 * theirs) {
            if let Some(victim) = host.victim.take() {
                self.war.feared.insert(victim, turn.now + 400 * turn.hz);
            }
            host.front.clear();
            for u in front {
                self.war.sent.remove(&u.id());
            }
            self.war.retreat_until = turn.now + 30 * turn.hz;
            let post = self.standable(world, toward(home, center, 7));
            self.march(turn, front, post, 5, false);
            host.mood = "retreat";
            return center;
        }

        // Who does not catch up in time goes home and comes with the next wave.
        if late.len() * 3 > front.len() {
            let since = *host.waiting.get_or_insert(turn.now);
            if turn.now > since + 45 * turn.hz {
                host.waiting = None;
                if group.len() >= 12 {
                    for u in &late {
                        host.front.remove(&u.id());
                        self.war.sent.remove(&u.id());
                    }
                    return center;
                }
            }
        } else {
            host.waiting = None;
        }

        let mut rams: Vec<Unit> = Vec::new();
        let mut riders = 0;
        for u in &group {
            let p = self.profile(u.kind());
            if p.siege {
                rams.push(*u);
            }
            riders += usize::from(p.rider);
        }
        let strong = riders >= 12 || group.len() >= 40 || (rams.len() >= 2 && group.len() >= 14);
        let engaged = self.fight(turn, &group, &close, 12);
        let free: Vec<Unit> =
            group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();

        let mut target = self.choose(host, center, strong);
        if let Some((id, k)) = target
            && stuck(host, turn, id, gap(center, k.center()) as i64, !engaged.is_empty())
        {
            self.bad_targets.insert(id, turn.now + 240 * turn.hz);
            if let Some(victim) = host.victim.take() {
                self.war.feared.insert(victim, turn.now + 600 * turn.hz);
            }
            host.target = None;
            host.storm = turn.now + 60 * turn.hz;
            self.keep_victim(turn, host, others, center, home);
            target = self.choose(host, center, strong);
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

        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 6, true);

        let heart = target.is_some_and(|(_, k)| trains(k.kind));
        if !heart {
            let victim = host.victim;
            let game = self
                .war
                .prey
                .values()
                .filter(|(owner, _, _)| Some(*owner) == victim)
                .map(|(_, tile, _)| *tile)
                .min_by_key(|t| (distance_squared(*t, center), *t));
            if let Some(tile) = game {
                let to = self.standable(world, tile);
                let to = self.reach(turn, center, to, tile);
                host.mood = "hunting";
                self.march(turn, &free, to, 3, true);
                return center;
            }
        }
        let Some((id, k)) = target else {
            host.mood = "searching";
            if late.len() * 2 <= front.len()
                && self.due("search", turn.now, 40 * turn.hz)
                && let Some(to) = self.unseen(turn, center)
            {
                self.march(turn, &free, to, 3, true);
            }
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
            let mut hands = Vec::new();
            for u in &free {
                if u.state.attack_target != Some(id)
                    && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                {
                    hands.push(u.id());
                }
            }
            for u in &rams {
                if u.state.attack_target != Some(id) && !hands.contains(&u.id()) && u.idle() {
                    hands.push(u.id());
                }
            }
            self.strike(turn, hands, id, true);
            return center;
        }
        host.mood = "marching";
        // Walk in legs, so that the fast do not leave the rams behind.
        let leg = if late.len() * 3 > front.len() {
            center
        } else if gap(center, k.center()) > 34.0 {
            let ahead = if rams.is_empty() { center } else { mean(&rams) };
            toward(ahead, k.center(), 24)
        } else {
            let side = k.area.width().max(k.area.height()) / 2 + 3;
            toward(k.center(), center, side)
        };
        let leg = self.standable(world, leg);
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
    pub(super) fn reach(
        &self,
        turn: &Turn<'_>,
        from: TileCoord,
        to: TileCoord,
        goal: TileCoord,
    ) -> TileCoord {
        let world = turn.world;
        if world.land_known(from)
            && !world.land_reachable(from, to)
            && let Some(edge) = world.land_frontier(from, goal)
        {
            return edge;
        }
        to
    }

    /// Group orders to attack one target. Whoever gets one is a veteran from now on.
    fn strike(&mut self, turn: &mut Turn<'_>, units: Vec<EntityId>, target: EntityId, raze: bool) {
        self.staff.sworn.extend(units.iter().copied());
        for part in units.chunks(CHUNK) {
            let order = Order::AttackSelection { units: part.to_vec(), target };
            let ask = if raze { Ask::Raze(target) } else { Ask::Foe(target) };
            self.send(turn, order, ask);
        }
    }

    /// Gives every soldier the best unit to strike at. Returns who has a target.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        // For each enemy: worth to a rider, worth to a bow.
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
            let (lance, bow) = if !e.is_military() {
                if e.kind() == UnitKind::Villager { (-2.0, -2.0) } else { (4.0, 4.0) }
            } else if p.siege || p.ranged {
                (-7.0, -5.0)
            } else if p.line == UnitKind::Spearman {
                (-3.0, -6.0)
            } else {
                (-5.0, -5.0)
            };
            targets.push((*e, lance + hurt, bow + hurt));
        }
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            let p = self.profile(u.kind());
            if p.siege {
                continue;
            }
            let best = targets
                .iter()
                .filter(|(e, _, _)| near(e.tile(), u.tile(), reach))
                .map(|(e, lance, bow)| {
                    let mut s = gap(e.tile(), u.tile()) + if p.ranged { *bow } else { *lance };
                    if u.state.attack_target == Some(e.id()) {
                        s -= 2.5;
                    }
                    let crowd = load.get(&e.id()).copied().unwrap_or(0);
                    let full =
                        if p.ranged { crowd * 4 > u32::from(e.state.hp) } else { crowd >= 4 };
                    if full {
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

    /// Group orders for everyone who is not there and not on the way. A formation walks as slowly
    /// as its slowest: only neighbours of one pace share one.
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, fight: bool) {
        let mut parties: BTreeMap<(bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) {
                continue;
            }
            let wait = if u.idle() { 3 } else { 12 };
            let same = self
                .war
                .sent
                .get(&u.id())
                .is_some_and(|(goal, at)| near(*goal, to, 5) && turn.now < at + wait * turn.hz);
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
                self.staff.sworn.insert(*id);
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

    /// Lay a bridge from the bank near `at` toward the goal, or finish the one that was begun.
    pub(super) fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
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
        hands.retain(|v| !world.land_known(v.tile()) || world.land_reachable(v.tile(), from));
        hands.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = hands.iter().take(5).map(Unit::id).collect();
        if !builders.is_empty() {
            eprintln!("{}s bridge from {from:?} to {to:?}", world.seconds());
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Site(B::Bridge, from));
        }
    }

    /// A reachable place to look at next; it is marked as looked at.
    pub(super) fn unseen(&mut self, turn: &Turn<'_>, from: TileCoord) -> Option<TileCoord> {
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
                self.war.swept.insert(tile, turn.now + 1500 * turn.hz);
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
        self.staff.sworn.insert(scout.id());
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

    /// The view window covers 128 tiles: the fronts in turn, home often, the rider or a seeker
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
        let fields: Vec<TileCoord> = self
            .staff
            .officers
            .values()
            .filter_map(|c| c.front.place)
            .chain(self.war.hosts.iter().filter_map(|h| h.place))
            .filter(|t| !near(*t, home, 45))
            .collect();
        let hit = hit || (self.home_hit > 0 && turn.now < self.home_hit + 12 * turn.hz);
        let tile = if slot % 4 == 0 || (hit && slot % 2 == 0) {
            home
        } else if !fields.is_empty() && (seeker.is_none() || slot % 2 == 1) {
            fields[(self.war.looking / 2) % fields.len()]
        } else if let Some(at) = seeker {
            at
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
pub fn stuck(host: &mut Host, turn: &Turn<'_>, id: EntityId, distance: i64, fighting: bool) -> bool {
    match host.anchor {
        Some((last, best, since)) if last == id && !fighting && distance + 3 >= best => {
            // Beside the building the rams need their time.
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
