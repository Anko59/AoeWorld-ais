//! The war: up to three hosts of bows, Knights and rams, each with its own victim until that realm
//! can train nobody and its last Villagers are run down. A reserve holds the towns; when it cannot,
//! the nearest host walks all the way home. While no enemy is known, lone soldiers look for the
//! last ones and the view visits them in turn. (From Bell and Lance and Warden, r1_018 and r2_036.)
use super::{Ai, Ask, Known, Turn, dangerous, gap, near, toward};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, Stockpile, TileCoord, Unit, UnitKind, UnitTask,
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
    /// Since when it waits for stragglers.
    waiting: Option<u64>,
    place: Option<TileCoord>,
    spot: usize,
    best: i64,
    since: u64,
    mood: &'static str,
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
    spy: Option<EntityId>,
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
    riders: BTreeMap<EntityId, (u64, UnitKind)>,
    /// The last raid on a town: how strong, where, when. The view is not always at home.
    alarm: Option<(f64, TileCoord, u64)>,
    profiles: BTreeMap<u16, Profile>,
    looking: usize,
    /// Where the walk to unseen country ended, and that country: places for bridges.
    shores: Vec<(TileCoord, TileCoord)>,
    /// Bowmen on their way under a roof, and until when they are left alone.
    entering: BTreeMap<EntityId, u64>,
    /// What each realm lost before our eyes lately: how much, and when the last of it fell.
    bled: BTreeMap<u64, (f64, u64)>,
}

impl War {
    pub fn describe(&self) -> String {
        let hosts: Vec<String> = self
            .hosts
            .iter()
            .filter(|h| !h.front.is_empty())
            .map(|h| format!("host {} at {:?} victim {:?} {}", h.front.len(), h.place, h.victim, h.mood))
            .collect();
        format!("launches {} seekers {} | {} |", self.launches, self.seekers.len(), hosts.join(" | "))
    }
}

fn assess(p: rules::UnitProfile, cost: Stockpile, rider: bool) -> Profile {
    let price = cost.food + cost.wood + cost.gold;
    // The table says 1 for every blade.
    let ranged = p.range >= 3;
    // A Knight rides down more Archers than his price says; a ram fights nobody.
    let edge = if p.siege {
        0.3
    } else if rider && ranged {
        1.5
    } else if rider && price > 90 {
        1.8
    } else {
        1.0
    };
    Profile {
        line: p.line,
        siege: p.siege,
        naval: p.naval,
        ranged,
        rider,
        worth: if price > 0 { f64::from(price) / 70.0 * edge } else { 1.0 },
    }
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::GuardTower | B::Keep)
}

/// What keeps a realm in the game.
fn trains(kind: B) -> bool {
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
            let rider = rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5;
            assess(rules::unit_profile(kind), rules::unit_cost(kind), rider)
        })
    }

    /// The public tables know nothing of foreign kinds; our own rules and our own eyes do.
    /// (From Steppe Wind.)
    pub fn introduce(&mut self, world: &aoe_sdk::World) {
        for u in world.my_units(None) {
            let kind = u.kind();
            if self.war.profiles.contains_key(&(kind as u16)) {
                continue;
            }
            let Some((civ, p)) =
                world.civilisation().and_then(|c| c.unit_profile(kind).map(|p| (c, p)))
            else {
                continue;
            };
            let rider = rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5
                || (kind.is_imported() && u.state.can_auto_scout);
            self.war.profiles.insert(kind as u16, assess(p, civ.unit_cost(kind, &[]), rider));
        }
        // A foreign soldier who lets an arrow go is a bowman, one who could scout sits on a horse.
        for shot in world.projectiles() {
            if let Some(u) = shot.attacker.and_then(|id| world.unit(id))
                && u.kind().is_imported()
            {
                self.profile(u.kind());
                if let Some(p) = self.war.profiles.get_mut(&(u.kind() as u16)) {
                    p.ranged = true;
                    p.rider |= u.state.can_auto_scout;
                }
            }
        }
    }

    pub fn worth(&mut self, units: &[Unit]) -> f64 {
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
                    self.war.riders.insert(e.id(), (turn.now, e.kind()));
                }
                self.war.foes.insert(e.id(), (owner, turn.now, p.worth, e.kind()));
            }
        }
        let (now, hz) = (turn.now, turn.hz);
        let dead = &self.fallen;
        // An army that broke on our Castles is not at home now: that realm is the next to fall.
        for id in dead {
            if let Some((owner, _, worth, _)) = self.war.foes.get(id) {
                let entry = self.war.bled.entry(*owner).or_insert((0.0, now));
                *entry = (entry.0 + worth, now);
            }
        }
        self.war.bled.retain(|_, (_, at)| now < *at + 200 * hz);
        self.war.foes.retain(|id, f| now < f.1 + 240 * hz && !dead.contains(id));
        self.war.riders.retain(|id, (at, _)| now < *at + 450 * hz && !dead.contains(id));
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
        let rider_kinds: Vec<UnitKind> = self.war.riders.values().map(|r| r.1).collect();
        let mut riders = 0;
        for kind in rider_kinds {
            riders += usize::from(self.profile(kind).rider);
        }
        let (mut bows, mut blades) = (0, 0);
        for kind in kinds {
            let p = self.profile(kind);
            if p.rider {
                continue;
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
        let reserve: Vec<Unit> = soldiers
            .iter()
            .filter(|u| !self.war.hosts.iter().any(|h| h.front.contains(&u.id())))
            .copied()
            .collect();

        // --- Home: whoever is near any of my buildings gets fought.
        let holdings: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .filter(|b| near(b.center(), home, 70) && !self.exposed(world, b.center()))
            .map(|b| b.center())
            .collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), home, 28) || holdings.iter().any(|t| near(e.tile(), *t, 11)))
            // Who stands under his own tower is no raider: the guard died there one by one.
            .filter(|e| !self.exposed(world, e.tile()))
            .take(120)
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders
            .iter()
            .filter(|e| dangerous(world, e))
            .copied()
            .collect();
        let seen = self.worth(&armed);
        if seen > 0.0 {
            self.war.alarm = Some((seen, mean(&armed), turn.now));
        }
        // What was at the gate a moment ago still is, also when the view is elsewhere.
        let alarm = self.war.alarm.filter(|(_, _, at)| turn.now < at + 14 * turn.hz);
        let danger = alarm.map_or(0.0, |a| a.0);
        // Only who stands at home guards it: an army on its way back is not there yet.
        let present: Vec<Unit> =
            reserve.iter().filter(|u| near(u.tile(), home, 55)).copied().collect();
        let hidden = self.hidden_guard(world);
        let field = self.worth(&present);
        let guard = field + hidden;
        let coming = self.worth(&reserve) + hidden;
        self.strongpoint(turn, &reserve, &armed, guard, danger);
        let reserve: Vec<Unit> = reserve
            .into_iter()
            .filter(|u| !self.war.entering.contains_key(&u.id()))
            .collect();
        // A Castle holds out by itself for a while: a host far away is called back only for what
        // guard and Castles together cannot stop.
        let keeps = world.my_complete_buildings(Some(B::Castle)).len().min(5) as f64;
        if danger > coming * 1.1 + 5.0 + 8.0 * keeps {
            let nearest = (0..HOSTS)
                .filter(|i| !fronts[*i].is_empty())
                .map(|i| (gap(mean(&fronts[i]), home), i))
                .filter(|(far, _)| *far < 80.0 || danger > 14.0)
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((far, i)) = nearest {
                eprintln!(
                    "{}s host {i} of {} called home from {far:.0} tiles: {danger:.0} against {coming:.0}",
                    world.seconds(),
                    fronts[i].len()
                );
                self.war.hosts[i] = Host { mood: "recalled", ..Host::default() };
                for u in &fronts[i] {
                    self.war.sent.remove(&u.id());
                }
                return;
            }
        }
        if !reserve.is_empty() {
            self.defend(turn, home, &reserve, &raiders, alarm.map(|a| a.1), guard, danger);
        }

        // --- Launch and reinforce.
        let age = world.economy().map(|e| e.age());
        let advanced = matches!(age, Some(Age::Castle | Age::Imperial));
        let ready = turn.now >= self.war.retreat_until && danger < 3.0;
        let marching: Vec<usize> = (0..HOSTS).filter(|i| !fronts[*i].is_empty()).collect();
        let taken: Vec<u64> = marching.iter().filter_map(|i| self.war.hosts[*i].victim).collect();
        if marching.is_empty() {
            // The parent marched with 30 to 45 men at minutes 33 to 46, lost all of them under
            // somebody's Town Center, and the next neighbour walked into the town they had left.
            let need = 85.0 + 22.0 * f64::from(self.war.launches.min(6));
            let late = world.seconds() > 5400 && field > 70.0;
            let strongest = self.foe_strength(None);
            let choice = self.next_victim(turn, home, home, &[]);
            let foe = choice.map_or(0.0, |v| self.foe_strength(Some(v)));
            // The counter-blow: whoever has just lost an army at our gate is hit before he has
            // another, by a smaller host than would march otherwise.
            let broken = choice.and_then(|v| self.war.bled.get(&v)).map_or(0.0, |b| b.0);
            let blow = advanced && broken > 20.0 && broken > foe && field > 55.0;
            let rams = present.iter().filter(|u| self.profile(u.kind()).siege).count();
            if ready
                && ((advanced && field > need && rams >= 2) || field > 1.7 * need || late || blow)
                && field > 1.4 * foe
                && field > 0.8 * strongest
            {
                if blow {
                    eprintln!("{}s counter-blow, he lost {broken:.0}", world.seconds());
                }
                self.launch(turn, 0, home, &present, &taken);
            }
        } else if let Some(free) = (0..HOSTS).find(|i| fronts[*i].is_empty())
            && marching.iter().all(|i| fronts[*i].len() >= 50)
            && self.next_victim(turn, home, home, &taken).is_some_and(|v| !taken.contains(&v))
        {
            // The hosts abroad are strong enough: what grows at home now takes another realm.
            if ready && field > 130.0 {
                self.launch(turn, free, home, &present, &taken);
            }
        } else if ready && present.len() >= 40 && field > 80.0 {
            // New soldiers follow in waves big enough to survive the road; some stay.
            let weak = marching.iter().min_by_key(|i| fronts[**i].len()).copied().unwrap_or(0);
            let stay = (present.len() / 3).max(24);
            let go = present.iter().skip(stay).map(|u| u.id());
            self.war.hosts[weak].front.extend(go);
        }

        // One host of five hundred takes one town at a time while the last realms build new ones.
        if ready
            && let Some(free) = (0..HOSTS).find(|i| self.war.hosts[*i].front.is_empty())
            && let Some(big) = marching.iter().copied().find(|i| fronts[*i].len() >= 200)
        {
            let from = mean(&fronts[big]);
            let victim = self.next_victim(turn, from, home, &taken);
            let other = victim.is_some_and(|v| !taken.contains(&v));
            let force = self.worth(&fronts[big]);
            if (other || fronts[big].len() >= 320) && force * 0.45 > self.foe_strength(None) {
                let mut rear: Vec<(i64, EntityId)> = fronts[big]
                    .iter()
                    .map(|u| (-distance_squared(u.tile(), from), u.id()))
                    .collect();
                rear.sort_unstable();
                rear.truncate(fronts[big].len() / 2);
                eprintln!("{}s host {big} splits, {} go at {victim:?}", world.seconds(), rear.len());
                for (_, id) in &rear {
                    self.war.hosts[big].front.remove(id);
                }
                fronts[big].retain(|u| !rear.iter().any(|(_, id)| *id == u.id()));
                self.war.hosts[free] = Host {
                    front: rear.into_iter().map(|(_, id)| id).collect(),
                    victim,
                    heart: turn.now,
                    mood: "split",
                    ..Host::default()
                };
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

    fn launch(&mut self, turn: &Turn<'_>, i: usize, home: TileCoord, units: &[Unit], taken: &[u64]) {
        self.war.launches += 1;
        let victim = self.next_victim(turn, home, home, taken);
        // A quarter always stays with the fields: Castles alone do not hold a town.
        let stay = units.len() / 4;
        self.war.hosts[i] = Host {
            front: units.iter().skip(stay).map(|u| u.id()).collect(),
            victim,
            heart: turn.now,
            mood: "leaving",
            ..Host::default()
        };
        eprintln!("{}s host {i} marches with {} at {victim:?}", turn.world.seconds(), units.len());
    }

    /// What the soldiers under our roofs are worth.
    fn hidden_guard(&mut self, world: &aoe_sdk::World) -> f64 {
        let kinds: Vec<UnitKind> =
            world.my_buildings(None).iter().flat_map(|b| b.garrison()).map(|g| g.kind).collect();
        kinds
            .into_iter()
            .filter(|k| *k != UnitKind::Villager && *k != UnitKind::Steward)
            .map(|k| self.profile(k).worth)
            .sum()
    }

    /// An empty Town Center shoots nothing at all, a full one eleven arrows, a full Castle
    /// twenty-one, and nobody inside can be hit. Outnumbered bowmen go under the roof that is
    /// attacked, and come out when the enemy is gone or weaker. (From Bastion Ledger, r3_041.)
    fn strongpoint(
        &mut self,
        turn: &mut Turn<'_>,
        reserve: &[Unit],
        armed: &[Unit],
        guard: f64,
        danger: f64,
    ) {
        self.war.entering.retain(|_, until| *until > turn.now);
        if !self.due("strongpoint", turn.now, 2 * turn.hz) {
            return;
        }
        let mut roofs: Vec<aoe_sdk::Building> = turn
            .world
            .my_buildings(None)
            .into_iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::Castle | B::TownCenter))
            .collect();
        roofs.sort_by_key(|b| (b.kind() != B::Castle, b.id()));
        for roof in roofs {
            let at = roof.center();
            let foes = armed.iter().filter(|e| near(e.tile(), at, 20)).count();
            let inside: Vec<EntityId> = roof
                .garrison()
                .iter()
                .filter(|g| g.kind != UnitKind::Villager && g.kind != UnitKind::Steward)
                .map(|g| g.id)
                .collect();
            if danger <= 0.0 || guard > danger * 1.7 {
                for id in inside {
                    let order = Order::Ungarrison { building: roof.id(), unit: Some(id) };
                    self.send(turn, order, Ask::Other("sally"));
                }
                continue;
            }
            if foes < 3 || guard > danger * 1.25 {
                continue;
            }
            // Eleven arrows are all a Town Center has; its other places are for Villagers.
            let most = if roof.kind() == B::Castle { 20 } else { 10 };
            let room = usize::from(roof.garrison_capacity()).saturating_sub(roof.garrison().len());
            let wanted = room.min(usize::saturating_sub(most, inside.len()));
            let mut hands: Vec<(i64, EntityId)> = Vec::new();
            for u in reserve {
                let p = self.profile(u.kind());
                if p.ranged
                    && !p.rider
                    && !p.siege
                    && !self.war.entering.contains_key(&u.id())
                    && near(u.tile(), at, 16)
                {
                    hands.push((distance_squared(u.tile(), at), u.id()));
                }
            }
            hands.sort_unstable();
            let units: Vec<EntityId> = hands.into_iter().take(wanted).map(|h| h.1).collect();
            if units.is_empty() {
                continue;
            }
            for id in &units {
                self.war.entering.insert(*id, turn.now + 9 * turn.hz);
                self.war.sent.remove(id);
            }
            let order = Order::GarrisonSelection { units, building: roof.id() };
            self.send(turn, order, Ask::Other("under the roof"));
        }
    }

    /// The Castle whose arrows cover the place where the enemy stands, else the town itself.
    fn bulwark(&self, turn: &Turn<'_>, home: TileCoord, alarm: TileCoord) -> TileCoord {
        turn.world
            .my_buildings(Some(B::Castle))
            .iter()
            .filter(|b| b.complete() && near(b.center(), home, 60) && near(b.center(), alarm, 30))
            .min_by_key(|b| (distance_squared(b.center(), alarm), b.id()))
            .map_or_else(|| toward(home, alarm, 4), |b| toward(b.center(), home, 4))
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
            let post = self.bulwark(turn, home, alarm);
            let close: Vec<Unit> = raiders
                .iter()
                .filter(|e| near(e.tile(), home, 11) || near(e.tile(), post, 11))
                .copied()
                .collect();
            (self.fight(turn, reserve, &close, 10), post, false)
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
        let blind =
            !self.known.iter().any(|(id, k)| trains(k.kind) && !self.bad_target(*id));
        if !blind || turn.world.seconds() < 1500 || soldiers.len() < 24 {
            self.war.seekers.clear();
            self.war.trail = None;
            return None;
        }
        let far = enemies
            .iter()
            .filter(|e| !near(e.tile(), home, 40))
            .max_by_key(|e| (distance_squared(e.tile(), home), e.id()));
        if let Some(e) = far {
            let old = self.war.trail.filter(|(_, at)| turn.now < at + 180 * turn.hz);
            if old.is_none_or(|(t, _)| gap(e.tile(), home) > gap(t, home)) {
                self.war.trail = Some((e.tile(), turn.now));
            }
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
        if self.war.shores.len() > 4 {
            let (edge, tile) = self.war.shores[0];
            if self.timers.get("bridge").is_none_or(|t| *t <= turn.now) {
                self.war.shores.remove(0);
                self.bridge(turn, edge, tile);
            }
        }
        // Three of four glances go to the seekers, the last to the army.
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

    /// Whom to attack: near, able to train, weak, reachable, not feared, not another host's.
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
        let mut heads: BTreeMap<u64, (f64, TileCoord)> = BTreeMap::new();
        for (_, k) in self.known.iter().filter(|(id, k)| trains(k.kind) && !self.bad_target(**id)) {
            let score = gap(k.center(), from) + 0.5 * gap(k.center(), home);
            let entry = heads.entry(k.owner).or_insert((score, k.center()));
            if score < entry.0 {
                *entry = (score, k.center());
            }
        }
        heads
            .into_iter()
            .map(|(owner, (near_by, _))| {
                let mut score = near_by + burden.get(&owner).copied().unwrap_or(0.0).min(110.0);
                if self.war.feared.get(&owner).is_some_and(|until| *until > turn.now) {
                    score += 260.0;
                }
                if taken.contains(&owner) {
                    score += 400.0;
                }
                score -= self.war.bled.get(&owner).map_or(0.0, |b| b.0.min(70.0));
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

    /// The victim's next building: what trains units long before houses.
    fn choose(&self, host: &Host, from: TileCoord, strong: bool) -> Option<(EntityId, Known)> {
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

    /// Everything a marching host does. Returns where it is.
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
        // Five hundred men do not stand within 18 tiles of anybody: measured like a small band
        // they wait for stragglers all the way and take half an hour for one town.
        let spread = 18 + ((front.len() as f64).sqrt() * 0.8) as i32 - 5;
        let spread = spread.max(18);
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

        let close: Vec<Unit> =
            enemies.iter().filter(|e| near(e.tile(), center, spread + 1)).copied().collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let theirs = self.worth(&armed);
        let ours = self.worth(&group);
        let late_worth = self.worth(&late);
        if front.len() < 7 || (theirs > 6.0 && (ours + late_worth * 0.5) < 0.8 * theirs) {
            eprintln!(
                "{}s retreat, {ours:.1} against {theirs:.1}, front {}",
                world.seconds(),
                front.len()
            );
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
        let (mut riders, mut lances) = (0, 0);
        for u in &group {
            let p = self.profile(u.kind());
            if p.siege {
                rams.push(*u);
            }
            riders += usize::from(p.rider);
            lances += usize::from(p.rider && !p.ranged);
        }
        // Knights hack a Town Center down in half a minute; a few bows only die under it.
        let strong = lances >= 12 || group.len() >= 40 || (rams.len() >= 2 && group.len() >= 14);
        let engaged = self.fight(turn, &group, &close, 12);
        let mut free: Vec<Unit> =
            group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();

        let mut target = self.choose(host, center, strong);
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

        // The stragglers walk to the group, the group waits for them if they are many.
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 6, true);

        // Villagers who fled are the realm of tomorrow: a few riders always hunt them, and
        // everybody does once nothing is left that trains.
        let heart = target.is_some_and(|(_, k)| trains(k.kind));
        let victim = host.victim;
        let game = self
            .war
            .prey
            .values()
            .filter(|(owner, t, _)| near(*t, center, 55) || (!heart && Some(*owner) == victim))
            .map(|(_, tile, _)| *tile)
            .min_by_key(|t| (distance_squared(*t, center), *t));
        if let Some(tile) = game {
            let to = self.standable(world, tile);
            let to = self.reach(turn, center, to, tile);
            if !heart {
                host.mood = "hunting";
                self.march(turn, &free, to, 3, true);
                return center;
            }
            if riders >= 18 {
                let mut party = Vec::new();
                for u in &free {
                    if party.len() < 6 && self.profile(u.kind()).rider {
                        party.push(*u);
                    }
                }
                free.retain(|u| !party.iter().any(|p| p.id() == u.id()));
                self.march(turn, &party, to, 3, true);
            }
        }

        let Some((id, k)) = target else {
            host.mood = "searching";
            self.search(turn, home, host, &free, center, late.len() * 2 > front.len());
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
            // Arrows hardly scratch a wall and a fort shoots back: with rams or lancers enough the
            // bows stand outside its reach and shoot whoever comes out at them.
            if self.covered(k.center()) && rams.len() * 3 + lances >= 6 {
                let mut bows = Vec::new();
                for u in &free {
                    let p = self.profile(u.kind());
                    if p.ranged && !p.siege {
                        bows.push(*u);
                    }
                }
                free.retain(|u| !bows.iter().any(|b| b.id() == u.id()));
                let side = if near(center, k.center(), 5) { home } else { center };
                let post = self.standable(world, toward(k.center(), side, 13));
                self.march(turn, &bows, post, 4, true);
            }
            let mut hands = Vec::new();
            for u in &free {
                if u.state.attack_target != Some(id)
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
    fn strike(&mut self, turn: &mut Turn<'_>, mut units: Vec<EntityId>, target: EntityId, raze: bool) {
        units.retain(|u| !self.bows.evading.contains_key(u));
        for part in units.chunks(CHUNK) {
            let order = Order::AttackSelection { units: part.to_vec(), target };
            let ask = if raze { Ask::Raze(target) } else { Ask::Foe(target) };
            self.send(turn, order, ask);
        }
    }

    /// Gives every soldier the best unit to strike at. Riders go for bows and siege and leave
    /// the spears to the Archers; nobody crowds one victim. Returns who has a target.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        // For each enemy: worth to a rider, worth to a bow, under a fort's arrows.
        let mut targets: Vec<(Unit, f64, f64, bool)> = Vec::new();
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
            targets.push((*e, lance + hurt, bow + hurt, self.covered(e.tile())));
        }
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            // Whoever steps back between two shots gets his target from his own clock.
            if self.bows.evading.contains_key(&u.id()) {
                engaged.insert(u.id());
                continue;
            }
            let p = self.profile(u.kind());
            if p.siege {
                continue;
            }
            let best = targets
                .iter()
                // No bow follows anybody under the arrows of a fort.
                .filter(|(e, _, _, under)| {
                    near(e.tile(), u.tile(), if p.ranged && *under { 6.min(reach) } else { reach })
                })
                .map(|(e, lance, bow, _)| {
                    let mut s = gap(e.tile(), u.tile()) + if p.ranged { *bow } else { *lance };
                    if u.state.attack_target == Some(e.id()) {
                        // A new target means a new draw.
                        s -= if p.ranged && near(e.tile(), u.tile(), 7) { 9.0 } else { 2.5 };
                    }
                    let crowd = load.get(&e.id()).copied().unwrap_or(0);
                    let full = if p.ranged { crowd * 4 > u32::from(e.state.hp) } else { crowd >= 4 };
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

    /// Group orders for everyone who is not there and not on the way. A formation gathers around
    /// its middle and walks as slowly as its slowest: only neighbours of one pace share one.
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, fight: bool) {
        let mut parties: BTreeMap<(bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) || self.bows.evading.contains_key(&u.id()) {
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
                const RING: [(i32, i32); 8] =
                    [(16, 0), (11, 11), (0, 16), (-11, 11), (-16, 0), (-11, -11), (0, -16), (11, -11)];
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
        // Who lives at home watches home: a raid seen late has already eaten the woodcutters.
        let sit = fields.is_empty() && seeker.is_none() && turn.world.seconds() > 1000;
        // Bows outside the view cannot be led.
        let battle = self.bows.battle.filter(|(_, at)| turn.now < at + 6 * turn.hz);
        let tile = if slot % 4 == 0 || (hit && slot % 2 == 0 && battle.is_none()) {
            home
        } else if let Some((at, _)) = battle.filter(|_| slot % 4 != 3) {
            at
        } else if sit && slot % 4 != 1 {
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
