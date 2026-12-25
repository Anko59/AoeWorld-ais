//! The war beside the pack: up to three hosts, each with its own victim until that realm can train
//! nobody. In a siege the bows stand back from Castles and Town Centers and shoot whoever comes out,
//! while rams and lancers break them. A guard measured by the last raids holds the towns, its bows
//! under the roofs when outnumbered; when that is not enough, only as many men as are missing turn
//! round. While no enemy is known, lone riders look for the last ones.
use super::{Ai, Ask, Known, Turn, gap, near, toward};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, Stockpile, TileCoord, Unit, UnitKind,
    Visibility, World, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Units in one group order.
const CHUNK: usize = 40;
const HOSTS: usize = 3;
/// After this many seconds the pack is over: whoever circles then is missing in a host.
const PACK_ENDS: u64 = 2900;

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
    anchor: Option<(TileCoord, u64)>,
    /// Where the host has been standing without breaking anything, and since when.
    halt: Option<(TileCoord, u64)>,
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
    /// The strongest raid of the last minutes, and when: so many men stay at home.
    peak: Option<(f64, u64)>,
    /// Bowmen on their way under a roof, and until when they are left alone.
    entering: BTreeMap<EntityId, u64>,
    retreat_until: u64,
    /// Realms that beat a host: until when another victim is preferred.
    feared: BTreeMap<u64, u64>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    /// The rider who looks for enemies; never part of the army.
    pub spy: Option<EntityId>,
    scout_goal: Option<(TileCoord, u64)>,
    /// This civilisation's scout takes no AutoScout: how far he has walked round the town.
    pub no_auto: bool,
    circled: usize,
    /// Soldiers who look for the last enemies one by one, with goal and patience.
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    /// The farthest place where an enemy unit was met while no building is known.
    trail: Option<(TileCoord, u64)>,
    /// Enemy Villagers seen lately: where and when.
    pub prey: BTreeMap<EntityId, (TileCoord, u64)>,
    /// Enemy soldiers seen lately: whose, when, worth, kind.
    foes: BTreeMap<EntityId, (u64, u64, f64, UnitKind)>,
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
            .map(|h| format!("host {} at {:?} victim {:?} {}", h.front.len(), h.place, h.victim, h.mood))
            .collect();
        format!("launches {} seekers {} | {} |", self.launches, self.seekers.len(), hosts.join(" | "))
    }

    pub fn forget(&mut self, id: EntityId) {
        self.sent.remove(&id);
    }
}

fn assess(p: rules::UnitProfile, cost: Stockpile, rider: bool) -> Profile {
    let price = cost.food + cost.wood + cost.gold;
    // The tables give one tile of range to whoever fights with a blade.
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

pub fn harmless(kind: B) -> bool {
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
            let rider = rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5;
            assess(rules::unit_profile(kind), rules::unit_cost(kind), rider)
        })
    }

    /// The public tables know nothing of foreign kinds; our own rules and our own eyes do.
    pub fn introduce(&mut self, world: &World) {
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
            if e.kind() == UnitKind::Villager {
                self.war.prey.insert(e.id(), (e.tile(), turn.now));
            } else if e.is_military() && e.kind() != UnitKind::Scout {
                let owner = self.owner_index(e.owner());
                let worth = self.profile(e.kind()).worth;
                self.war.foes.insert(e.id(), (owner, turn.now, worth, e.kind()));
            }
        }
        let (now, hz) = (turn.now, turn.hz);
        let dead = &self.fallen;
        self.war.foes.retain(|id, f| now < f.1 + 240 * hz && !dead.contains(id));
        self.war.prey.retain(|id, (tile, at)| {
            now < *at + 100 * hz
                && !dead.contains(id)
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 4)))
        });
        self.fallen.clear();
    }

    /// Enemy riders, bowmen on foot and infantry seen in the last minutes.
    pub fn foes_seen(&mut self) -> (usize, usize, usize) {
        let kinds: Vec<UnitKind> = self.war.foes.values().map(|f| f.3).collect();
        let (mut riders, mut bows, mut blades) = (0, 0, 0);
        for kind in kinds {
            let p = self.profile(kind);
            riders += usize::from(p.rider);
            bows += usize::from(p.ranged && !p.rider && !p.siege);
            blades += usize::from(!p.ranged && !p.rider && !p.siege);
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
        if spy.is_none() && self.known.is_empty() && soldiers.len() >= 6 {
            // One soldier takes the dead Scout's place while no enemy is known.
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
        self.horde.pack.retain(|id| alive.contains(id));
        let (pack, soldiers): (Vec<Unit>, Vec<Unit>) =
            soldiers.iter().partition(|u| self.horde.pack.contains(&u.id()));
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

        // --- Home: whoever is near any of my buildings gets fought.
        let holdings: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .filter(|b| near(b.center(), home, 70))
            .map(|b| b.center())
            .collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), home, 28) || holdings.iter().any(|t| near(e.tile(), *t, 11)))
            .take(100)
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders.iter().filter(|e| e.is_military()).copied().collect();
        let seen = self.worth(&armed);
        if seen > 0.0 {
            self.war.alarm = Some((seen, mean(&armed), turn.now));
        }
        // What was at the gate a moment ago still is, also when the view is elsewhere.
        let alarm = self.war.alarm.filter(|(_, _, at)| turn.now < at + 14 * turn.hz);
        let danger = alarm.map_or(0.0, |a| a.0);
        // What came once comes again: the guard is measured by it for some minutes.
        if self.war.peak.is_none_or(|(peak, t)| seen >= peak || turn.now > t + 240 * turn.hz) {
            self.war.peak = Some((seen, turn.now));
        }
        let raid = alarm.map_or(home, |a| a.1);
        let hidden = self.hidden_guard(world);
        let coming = self.worth(&reserve) + hidden;
        if danger > coming * 0.9 + 3.0 && !pack.is_empty() {
            // The riders are the fastest help there is.
            self.disband(turn, "the town burns", 25);
        } else if world.seconds() > PACK_ENDS && !pack.is_empty() {
            self.disband(turn, "the hosts need everybody", 1_000_000);
        }
        // Relief (from Fort and Lance): only as many men as the raid needs turn round, the nearest
        // first, never the rams; the war goes on without them.
        let crisis =
            self.worker_losses.iter().filter(|(_, t)| near(*t, raid, 32)).count() >= 3;
        if danger > 6.0 && coming < danger * 1.1 && self.due("relief", turn.now, 12 * turn.hz) {
            let mut away: Vec<(i64, EntityId, usize, Unit)> = Vec::new();
            for (i, front) in fronts.iter().enumerate() {
                for u in front {
                    if !self.profile(u.kind()).siege {
                        away.push((distance_squared(u.tile(), raid), u.id(), i, *u));
                    }
                }
            }
            away.sort_by_key(|(far, id, _, _)| (*far, *id));
            let mut shortfall = danger * 1.35 + 3.0 - coming;
            let mut called = 0;
            for (_, id, i, u) in away {
                if shortfall <= 0.0 || (!crisis && !near(u.tile(), raid, 110)) {
                    break;
                }
                shortfall -= self.profile(u.kind()).worth;
                self.war.hosts[i].front.remove(&id);
                self.war.sent.remove(&id);
                fronts[i].retain(|o| o.id() != id);
                reserve.push(u);
                called += 1;
            }
            if called > 0 {
                eprintln!(
                    "{}s {called} men called back to {raid:?}: {danger:.0} against {coming:.0}",
                    world.seconds()
                );
            }
        }
        // The guard stands at the town that is attacked, not always at the first one.
        let base = world
            .my_complete_buildings(Some(B::TownCenter))
            .iter()
            .map(|b| b.center())
            .min_by_key(|t| (distance_squared(*t, raid), *t))
            .unwrap_or(home);
        let present: Vec<Unit> = reserve
            .iter()
            .filter(|u| near(u.tile(), base, 55) || near(u.tile(), home, 55))
            .copied()
            .collect();
        let field = self.worth(&present);
        let guard = field + hidden;
        self.strongpoint(turn, &reserve, &armed, guard, danger);
        reserve.retain(|u| !self.war.entering.contains_key(&u.id()));
        if !reserve.is_empty() {
            self.defend(turn, base, &reserve, &raiders, alarm.map(|a| a.1), guard, danger);
        }

        // --- Launch and reinforce. What stays is measured by worth: the last raids, and a part of
        // the whole army that no neighbour takes lightly.
        let stay = self
            .war
            .peak
            .map_or(0.0, |p| p.0 * 0.85)
            .min(110.0)
            .max((soldiers.len() as f64 * 0.22).clamp(7.0, 70.0));
        let mut wave: Vec<Unit> = Vec::new();
        let mut held = hidden * 0.5;
        let mut order: Vec<Unit> =
            present.iter().filter(|u| !self.war.entering.contains_key(&u.id())).copied().collect();
        // The hurt and the bows on foot stay, riders and rams go.
        let mut rank: BTreeMap<EntityId, (bool, bool, i64)> = BTreeMap::new();
        for u in &order {
            let p = self.profile(u.kind());
            rank.insert(u.id(), (p.siege, p.rider, distance_squared(u.tile(), home)));
        }
        order.sort_by_key(|u| (rank[&u.id()], u.id()));
        for u in order {
            let p = self.profile(u.kind());
            if !p.siege && held < stay {
                held += p.worth;
            } else {
                wave.push(u);
            }
        }
        let value = self.worth(&wave);
        let age = world.economy().map(|e| e.age());
        let advanced = matches!(age, Some(Age::Castle | Age::Imperial));
        let ready = turn.now >= self.war.retreat_until && danger < 3.0;
        let marching: Vec<usize> = (0..HOSTS).filter(|i| !fronts[*i].is_empty()).collect();
        let taken: Vec<u64> = marching.iter().filter_map(|i| self.war.hosts[*i].victim).collect();
        if !ready || !advanced || wave.is_empty() {
            // Nobody leaves.
        } else if marching.is_empty() {
            // Between Fort and Lance's eighteen men and the hundred of Bastion Ledger: enough to
            // come back, soon enough to find a neighbour who still has few.
            let need = 52.0 + 16.0 * f64::from(self.war.launches.min(6));
            let victim = self.next_victim(home, home, &[]);
            let foe = victim.map_or(0.0, |v| self.foe_strength(Some(v)));
            // With nobody known the seekers look first: a host that walks blind never arrives.
            let known = victim.is_some() || wave.len() >= 85;
            let mut rams = 0;
            let mut lances = 0;
            for u in &wave {
                let p = self.profile(u.kind());
                rams += usize::from(p.siege);
                lances += usize::from(p.rider && !p.ranged);
            }
            let breaks = rams >= 2 || lances >= 14 || wave.len() >= 50;
            if known && ((value > need && breaks) || value > 1.8 * need) && value > 1.3 * foe {
                self.launch(turn, 0, home, &wave, &taken);
            }
        } else if let Some(free) = (0..HOSTS).find(|i| fronts[*i].is_empty())
            && marching.iter().all(|i| fronts[*i].len() >= 55)
            && self.next_victim(home, home, &taken).is_some_and(|v| {
                !taken.contains(&v) && value > 90.0_f64.max(1.3 * self.foe_strength(Some(v)))
            })
        {
            // The hosts abroad are strong enough: what grew at home takes another realm.
            self.launch(turn, free, home, &wave, &taken);
        } else {
            // New soldiers follow in packets big enough to survive the road.
            let weak = marching.iter().min_by_key(|i| fronts[**i].len()).copied().unwrap_or(0);
            let packet = (fronts[weak].len() / 5).clamp(10, 30);
            let filling = fronts[weak].len() < 55 || marching.len() == HOSTS || value > 200.0;
            if wave.len() >= packet && filling {
                self.war.hosts[weak].front.extend(wave.iter().map(Unit::id));
            }
        }
        // One host of five hundred takes one town at a time while the last realms build new ones.
        if ready
            && let Some(free) = (0..HOSTS).find(|i| self.war.hosts[*i].front.is_empty())
            && let Some(big) = marching.iter().copied().find(|i| fronts[*i].len() >= 180)
        {
            let from = mean(&fronts[big]);
            let victim = self.next_victim(from, home, &taken);
            let other = victim.is_some_and(|v| !taken.contains(&v));
            let force = self.worth(&fronts[big]);
            if (other || fronts[big].len() >= 320) && force * 0.45 > self.foe_strength(None) {
                let mut rear: Vec<(i64, EntityId)> = fronts[big]
                    .iter()
                    .map(|u| (-distance_squared(u.tile(), from), u.id()))
                    .collect();
                rear.sort_unstable();
                rear.truncate(fronts[big].len() / 2);
                let ids: BTreeSet<EntityId> = rear.into_iter().map(|(_, id)| id).collect();
                eprintln!("{}s host {big} splits, {} at {victim:?}", world.seconds(), ids.len());
                self.war.hosts[big].front.retain(|id| !ids.contains(id));
                fronts[big].retain(|u| !ids.contains(&u.id()));
                self.war.hosts[free] = Host {
                    front: ids,
                    victim,
                    heart: turn.now,
                    mood: "split",
                    ..Host::default()
                };
            }
        }
        // Whoever has just been given to a host is no longer at home. The pack is for horse
        // archers alone, and only until the hosts are what counts.
        let rest: Vec<Unit> = present
            .iter()
            .filter(|u| !self.war.hosts.iter().any(|h| h.front.contains(&u.id())))
            .copied()
            .collect();
        if self.steppe == Some(true) && (900..PACK_ENDS - 300).contains(&world.seconds()) {
            self.muster(turn, home, &rest, danger);
        }
        let pack: Vec<Unit> =
            pack.into_iter().filter(|u| self.horde.pack.contains(&u.id())).collect();
        if !pack.is_empty() {
            self.run_pack(turn, home, &pack, &enemies);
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

    /// What the soldiers under our roofs are worth.
    fn hidden_guard(&mut self, world: &World) -> f64 {
        let kinds: Vec<UnitKind> =
            world.my_buildings(None).iter().flat_map(|b| b.garrison()).map(|g| g.kind).collect();
        kinds
            .into_iter()
            .filter(|k| *k != UnitKind::Villager && *k != UnitKind::Steward)
            .map(|k| self.profile(k).worth)
            .sum()
    }

    /// An empty Town Center shoots nothing at all, a full one eleven arrows, a full Castle
    /// twenty-one, and nobody inside can be hit. Outnumbered bowmen on foot go under the roof that
    /// is attacked and come out when the enemy is weaker (after Bastion Ledger, r3_041).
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
            let foes = armed.iter().filter(|e| near(e.tile(), at, 20)).count();
            if foes < 3 || guard > danger * 1.25 {
                continue;
            }
            // Eleven arrows are all a Town Center has; its other places are for Villagers.
            let most: usize = if roof.kind() == B::Castle { 20 } else { 10 };
            let room = usize::from(roof.garrison_capacity()).saturating_sub(roof.garrison().len());
            let wanted = room.min(most.saturating_sub(inside.len()));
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

    fn launch(&mut self, turn: &Turn<'_>, i: usize, home: TileCoord, units: &[Unit], taken: &[u64]) {
        self.war.launches += 1;
        let victim = self.next_victim(home, home, taken);
        self.war.hosts[i] = Host {
            front: units.iter().map(|u| u.id()).collect(),
            victim,
            heart: turn.now,
            mood: "leaving",
            ..Host::default()
        };
        eprintln!(
            "{}s host {i} marches with {} at {victim:?}",
            turn.world.seconds(),
            units.len()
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

    /// While nothing is known that trains units, soldiers go to unseen corners, each alone, and
    /// the view visits them in turn, whether a host is out or not. Enemy units met far from home
    /// show where to look next. Returns what the view should show.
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
            // Back to the reserve, which needs everybody now.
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
        let mut eyes: Vec<(bool, &Unit)> = Vec::new();
        for u in soldiers {
            let p = self.profile(u.kind());
            if !p.siege && !self.war.seekers.contains_key(&u.id()) {
                eyes.push((!p.rider, u));
            }
        }
        eyes.sort_by_key(|(slow, u)| (*slow, u.id()));
        let wanted = (soldiers.len() / 8).clamp(3, 10);
        for (_, u) in eyes {
            if self.war.seekers.len() >= wanted {
                break;
            }
            for host in &mut self.war.hosts {
                host.front.remove(&u.id());
            }
            self.war.seekers.insert(u.id(), (u.tile(), 0));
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

    /// Whom to attack: near, able to train, weak, not feared, not the other host's.
    fn next_victim(&self, from: TileCoord, home: TileCoord, taken: &[u64]) -> Option<u64> {
        let mut burden: BTreeMap<u64, f64> = BTreeMap::new();
        for k in self.known.values().filter(|k| k.kind == B::Castle) {
            *burden.entry(k.owner).or_default() += 25.0;
        }
        for (owner, _, worth, _) in self.war.foes.values() {
            *burden.entry(*owner).or_default() += worth * 0.35;
        }
        self.known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_target(**id))
            .map(|(_, k)| {
                let mut score = gap(k.center(), from) + 0.5 * gap(k.center(), home);
                score += burden.get(&k.owner).copied().unwrap_or(0.0).min(90.0);
                if self.war.feared.contains_key(&k.owner) {
                    score += 250.0;
                }
                if taken.contains(&k.owner) {
                    score += 400.0;
                }
                if !trains(k.kind) {
                    score += 150.0;
                }
                (score, k.owner)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, owner)| owner)
    }

    /// The realm under attack stays the same until it can train nobody.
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
            // Houses and camps: his last Villagers are near them, but not for ever.
            if rest(false) && turn.now < host.heart + 200 * turn.hz {
                return;
            }
            eprintln!("{}s victim {victim} can train nobody that we know", turn.world.seconds());
        }
        host.victim = self.next_victim(from, home, others);
        host.heart = turn.now;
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
                    B::Monastery | B::Market => 6,
                    B::House => 60,
                    _ => 40,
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
        // Five hundred men do not stand within 18 tiles of anybody: measured like a small band they
        // wait for stragglers all the way.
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
        // A real soldier's tile: the mean of a group may lie in a forest or a river.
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

        // Standing for minutes on one spot, whatever the reason, is no war: another realm then.
        match host.halt {
            Some((tile, since)) if near(tile, center, 8) && host.mood != "siege" => {
                if turn.now > since + 150 * turn.hz {
                    eprintln!("{}s host stands still at {center:?}: {}", world.seconds(), host.mood);
                    if let Some(victim) = host.victim.take() {
                        self.war.feared.insert(victim, turn.now + 600 * turn.hz);
                    }
                    host.target = None;
                    host.halt = None;
                    // Walls and Houses may bar the way: for a while, tear down whatever is near.
                    host.storm = turn.now + 100 * turn.hz;
                    self.keep_victim(turn, host, others, center, home);
                }
            }
            _ => host.halt = Some((center, turn.now)),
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
        if let Some((id, _)) = target
            && stuck(host, turn.now, turn.hz, center, !engaged.is_empty())
        {
            self.bad_targets.insert(id, turn.now + 90 * turn.hz);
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
            // Nothing in reach: send everybody at the victim itself and let the way be found,
            // the server walks round what our own marching cannot.
            if close.is_none()
                && let Some((id, _)) = target
                && self.due("charge", turn.now, 20 * turn.hz)
            {
                let units: Vec<EntityId> = free.iter().map(|u| u.id()).collect();
                self.strike(turn, units, id, true);
                host.mood = "charging";
                return center;
            }
        }
        host.target = target.map(|(id, _)| id);

        // The stragglers walk to the group, the group waits for them if they are many.
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 6, true);

        // Villagers who fled are the realm of tomorrow: a few riders always hunt them, and
        // everybody does once nothing is left that trains.
        let heart = target.is_some_and(|(_, k)| trains(k.kind));
        let game = self
            .war
            .prey
            .values()
            .map(|(tile, _)| *tile)
            .filter(|t| near(*t, center, 55) && (!heart || !self.covered(*t)))
            .min_by_key(|t| (distance_squared(*t, center), *t));
        if let Some(tile) = game {
            let to = self.standable(world, tile);
            let to = self.reach(turn, center, to, tile);
            if !heart {
                host.mood = "hunting";
                self.march(turn, &free, to, 3, true);
                return center;
            }
            if riders >= 14 {
                let mut party = Vec::new();
                for u in &free {
                    if party.len() < 7 && self.profile(u.kind()).rider {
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
        if shown && near(k.center(), center, 20) {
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
        let straggling = late.len() * 3 > front.len();
        let leg = if straggling {
            center
        } else if gap(center, k.center()) > 34.0 {
            let ahead = if rams.is_empty() { center } else { mean(&rams) };
            toward(ahead, k.center(), 24)
        } else {
            let side = k.area.width().max(k.area.height()) / 2 + 3;
            toward(k.center(), center, side)
        };
        let leg = self.standable(world, leg);
        let leg = self.reach(turn, center, leg, k.center());
        self.march(turn, &free, leg, 3, true);
        center
    }

    /// `to` itself, or as near to the goal as the known ground allows.
    pub fn reach(&self, turn: &Turn<'_>, from: TileCoord, to: TileCoord, goal: TileCoord) -> TileCoord {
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
        units.retain(|u| !self.horde.evading.contains_key(u));
        for part in units.chunks(CHUNK) {
            let order = Order::AttackSelection { units: part.to_vec(), target };
            let ask = if raze { Ask::Raze(target) } else { Ask::Foe(target) };
            self.send(turn, order, ask);
        }
    }

    /// Gives every soldier the best unit to strike at. Lancers go for bows and siege and leave
    /// the spears to the bows; nobody crowds one victim. A bow keeps the target it has drawn at,
    /// and nobody follows one under the arrows of a fort. Returns who has a target.
    pub fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        // For each enemy: worth to a lance, worth to a bow, under a fort's arrows.
        let mut targets: Vec<(Unit, f64, f64, bool)> = Vec::new();
        for e in enemies {
            if targets.len() >= 80 {
                break;
            }
            if self.bad_target(e.id()) || !e.alive() {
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
            if self.horde.evading.contains_key(&u.id()) {
                engaged.insert(u.id());
                continue;
            }
            let p = self.profile(u.kind());
            if p.siege {
                continue;
            }
            let best = targets
                .iter()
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
    /// its middle and walks as slowly as its slowest: only neighbours of one pace share one.
    pub fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, fight: bool) {
        let mut parties: BTreeMap<(bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) || self.horde.evading.contains_key(&u.id()) {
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
        for units in parties.into_values().take(10) {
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
        for _ in 0..spots.len() {
            if host.spot >= spots.len()
                || world.visibility(spots[host.spot]) == Visibility::Unexplored
            {
                break;
            }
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

    /// Lay a bridge from the bank near `at` toward the goal.
    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if !self.due("bridge", turn.now, 25 * turn.hz) {
            return;
        }
        let world = turn.world;
        let bank = world.land_frontier(at, goal).unwrap_or(at);
        let Some((from, to)) = world
            .find_bridge_site(bank, goal)
            .or_else(|| world.find_bridge_site(at, goal))
        else {
            return;
        };
        let mut builders: Vec<Unit> = world.my_units(Some(UnitKind::Villager));
        builders.retain(|v| !world.land_known(v.tile()) || world.land_reachable(v.tile(), from));
        builders.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = builders.iter().take(5).map(Unit::id).collect();
        if !builders.is_empty() {
            eprintln!("{}s bridge from {from:?} to {to:?}", world.seconds());
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Other("bridge"));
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

    /// The view window covers 128 tiles, and bows outside it cannot be led: two of three glances
    /// go to where arrows fly, the others to the hosts and the pack in turn, home often.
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
        let mut fields: Vec<TileCoord> = self.war.hosts.iter().filter_map(|h| h.place).collect();
        fields.extend(self.horde.place);
        let hit = hit || (self.home_hit > 0 && turn.now < self.home_hit + 12 * turn.hz);
        let battle = self.horde.battle.filter(|(_, at)| turn.now < at + 6 * turn.hz);
        let tile = if slot % 4 == 0 || (hit && slot % 2 == 0) {
            home
        } else if let Some((at, _)) = battle.filter(|_| slot % 4 != 3) {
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

fn stuck(host: &mut Host, now: u64, hz: u64, at: TileCoord, fighting: bool) -> bool {
    match host.anchor {
        Some((tile, since)) if near(tile, at, 4) && !fighting => {
            let late = now > since + 90 * hz;
            if late {
                host.anchor = None;
            }
            late
        }
        _ => {
            host.anchor = Some((at, now));
            false
        }
    }
}
