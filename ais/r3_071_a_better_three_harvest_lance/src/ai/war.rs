//! The war: up to three hosts, each with its own victim until that realm can train nobody. A
//! reserve that grows with the army holds the towns; when it cannot, the nearest host comes home
//! all the way. While no enemy is known, lone soldiers look for the last ones.
use super::{Ai, Ask, Known, Turn, gap, near, toward};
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
    index: usize,
    front: BTreeSet<EntityId>,
    victim: Option<u64>,
    target: Option<EntityId>,
    /// When a building that keeps the victim alive was last known.
    heart: u64,
    /// The target, the nearest we ever were to it, and since when we get no nearer.
    anchor: Option<(EntityId, i64, u64)>,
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

struct Threat {
    owner: u64,
    seen: u64,
    power: f64,
    tile: TileCoord,
    kind: UnitKind,
}

#[derive(Default)]
pub struct War {
    /// Who covers a young colony, and which one until when.
    escorts: BTreeSet<EntityId>,
    station: Option<(TileCoord, u64)>,
    hosts: [Host; HOSTS],
    launches: u32,
    retreat_until: u64,
    /// The cooldown and attack strength needed after a defeat or route failure.
    feared: BTreeMap<u64, (u64, f64)>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    /// The rider who looks for enemies; never part of the army.
    pub spy: Option<EntityId>,
    scout_goal: Option<(TileCoord, u64)>,
    rides: u32,
    /// Soldiers who look for the last enemies one by one, with goal and patience.
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    /// The farthest place where an enemy unit was met while no building is known.
    trail: Option<(TileCoord, u64)>,
    /// Enemy Villagers seen lately: where and when.
    prey: BTreeMap<EntityId, (TileCoord, u64, u64)>,
    /// Enemy soldiers seen lately: whose, when, how strong, where, and what.
    foes: BTreeMap<EntityId, Threat>,
    /// The last raid on a town: how strong, where, when. The view is not always at home.
    alarm: Option<(f64, TileCoord, u64)>,
    profiles: BTreeMap<u16, Profile>,
    looking: usize,
    /// Where the walk to unseen country ended, and that country: places for bridges.
    shores: Vec<(TileCoord, TileCoord)>,
    bridge_stone_until: u64,
    fleet_goal: Option<(EntityId, u64)>,
    field_view: usize,
    entering: BTreeMap<EntityId, u64>,
}

impl War {
    pub fn host_of(&self, id: EntityId) -> Option<usize> {
        self.hosts.iter().position(|h| h.front.contains(&id))
    }

    pub fn host_near(&self, tile: TileCoord, reach: i32) -> Option<usize> {
        self.hosts.iter().position(|h| !h.front.is_empty() && h.place.is_some_and(|p| near(p, tile, reach)))
    }

    /// Soldiers of others than `but` seen near a place in the last `span` ticks, by worth.
    pub fn strangers(&self, tile: TileCoord, reach: i32, but: u64, now: u64, span: u64) -> f64 {
        self.foes.values()
            .filter(|f| f.owner != but && f.seen + span >= now && near(f.tile, tile, reach))
            .map(|f| f.power).sum()
    }

    /// The soldiers of each rival seen in the last minutes, by worth.
    pub fn strengths(&self) -> BTreeMap<u64, f64> {
        let mut sums = BTreeMap::new();
        for foe in self.foes.values() {
            *sums.entry(foe.owner).or_insert(0.0) += foe.power;
        }
        sums
    }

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

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

/// What keeps a realm in the game.
fn trains(kind: B) -> bool {
    matches!(
        kind,
        B::TownCenter | B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop
            | B::Castle | B::Dock | B::Monastery | B::Market | B::Wonder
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
    pub(super) fn funding_crossing(&self, turn: &Turn<'_>) -> bool {
        self.known.is_empty() && turn.now < self.war.bridge_stone_until
    }

    /// The public tables are searched on every question, so the answers are kept.
    pub fn profile(&mut self, kind: UnitKind) -> Profile {
        *self.war.profiles.entry(kind as u16).or_insert_with(|| {
            let p = rules::unit_profile(kind);
            let cost = rules::unit_cost(kind);
            let price = cost.food + cost.wood + cost.gold;
            let rider = p.line == UnitKind::Scout || rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5;
            // A Knight rides down more Archers than his price says; a ram fights nobody.
            let edge = if p.siege {
                0.3
            } else if rider && price > 90 {
                1.8
            } else {
                1.0
            };
            Profile {
                line: p.line,
                siege: p.siege,
                naval: p.naval,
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
            if e.kind() == UnitKind::Villager {
                let owner = self.owner_index(e.owner());
                self.war.prey.insert(e.id(), (e.tile(), turn.now, owner));
            } else if e.is_military() && e.kind() != UnitKind::Scout {
                let owner = self.owner_index(e.owner());
                let worth = self.profile(e.kind()).worth;
                self.war.foes.insert(e.id(), Threat {
                    owner,
                    seen: turn.now,
                    power: worth,
                    tile: e.tile(),
                    kind: e.kind(),
                });
            }
        }
        let (now, hz) = (turn.now, turn.hz);
        let dead = &self.fallen;
        self.war.foes.retain(|id, f| now < f.seen + 240 * hz && !dead.contains(id));
        self.war.prey.retain(|id, (tile, at, _)| {
            !dead.contains(id) && now < *at + 240 * hz
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 4)))
        });
        self.fallen.clear();
    }

    pub(super) fn enemy_mix(&self, turn: &Turn<'_>, home: TileCoord) -> [usize; 3] {
        let mut mix = [0; 3];
        for foe in self.war.foes.values() {
            if turn.now > foe.seen + 50 * turn.hz || !near(foe.tile, home, 55) {
                continue;
            }
            if let Some(p) = self.war.profiles.get(&(foe.kind as u16)) {
                mix[0] += usize::from(p.rider);
                mix[1] += usize::from(p.ranged);
                mix[2] += usize::from(p.line == UnitKind::Spearman);
            }
        }
        mix
    }

    /// No enemy force was seen near this place lately.
    pub(super) fn quiet(&self, turn: &Turn<'_>, at: TileCoord) -> bool {
        self.war.foes.values()
            .filter(|foe| near(foe.tile, at, 28) && foe.seen + 40 * turn.hz > turn.now)
            .map(|foe| foe.power).sum::<f64>() < 6.0
    }

    /// A part of the army stands by the settlers until the colony has its own soldiers.
    fn escort(&mut self, turn: &mut Turn<'_>, soldiers: &mut Vec<Unit>, enemies: &[Unit]) {
        if let Some(trek) = &self.trek {
            self.war.station = Some((trek.at, turn.now + 165 * turn.hz));
        }
        let Some((at, _)) = self.war.station.filter(|(_, until)| *until > turn.now) else {
            self.war.escorts.clear();
            return;
        };
        if self.due("escort", turn.now, 5 * turn.hz) {
            let wanted = (soldiers.len() / 7).clamp(5, 32);
            let mut near_by: Vec<Unit> = soldiers.iter()
                .filter(|u| near(u.tile(), at, 80) && !self.profile(u.kind()).siege).copied().collect();
            near_by.sort_by_key(|u| (!self.war.escorts.contains(&u.id()), distance_squared(u.tile(), at), u.id()));
            self.war.escorts = near_by.into_iter().take(wanted).map(|u| u.id()).collect();
        }
        let detail: Vec<Unit> = soldiers.iter().filter(|u| self.war.escorts.contains(&u.id())).copied().collect();
        soldiers.retain(|u| !self.war.escorts.contains(&u.id()));
        let threats: Vec<Unit> = enemies.iter().filter(|e| near(e.tile(), at, 20)).copied().collect();
        let engaged = self.fight(turn, &detail, &threats, 16);
        let free: Vec<Unit> = detail.into_iter().filter(|u| !engaged.contains(&u.id())).collect();
        let post = self.standable(turn.world, at);
        self.march(turn, &free, post, 7, true);
    }

    /// The victims of all hosts but one.
    fn taken(&self, but: usize) -> Vec<u64> {
        self.war
            .hosts
            .iter()
            .enumerate()
            .filter(|(i, h)| *i != but && !h.front.is_empty())
            .filter_map(|(_, h)| h.victim)
            .collect()
    }

    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let rider = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let mut soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.alive() && (u.is_military() || u.kind() == rider || u.kind() == UnitKind::Scout))
            .collect();
        let fleet: Vec<Unit> = soldiers.iter().filter(|u| self.profile(u.kind()).naval).copied().collect();
        soldiers.retain(|u| !self.profile(u.kind()).naval);
        let mut spy = soldiers.iter().find(|u| Some(u.id()) == self.scout_id).copied();
        let mut known_realms = self.known.values().filter(|k| trains(k.kind)).map(|k| k.owner);
        let first = known_realms.next();
        let other_realm = known_realms.any(|owner| Some(owner) != first);
        if spy.is_none() && (!other_realm && soldiers.len() >= 10 || soldiers.len() >= 24) {
            spy = soldiers.iter().find(|u| Some(u.id()) == self.war.spy)
                .or_else(|| soldiers.iter().find(|u| self.profile(u.kind()).rider && self.war.host_of(u.id()).is_none()))
                .or_else(|| soldiers.iter().find(|u| !self.war.hosts.iter().any(|h| h.front.contains(&u.id()))
                    && !self.war.seekers.contains_key(&u.id()) && !self.profile(u.kind()).siege)).copied();
        }
        self.war.spy = spy.map(|u| u.id());
        soldiers.retain(|u| Some(u.id()) != self.war.spy);
        let mut enemies = world.visible_enemies();
        self.navy(turn, &fleet, &enemies);
        enemies.retain(|e| !self.profile(e.kind()).naval);
        self.watch(turn, &soldiers, &enemies);
        if let Some(spy) = spy {
            self.scout(turn, spy, home);
        }

        self.escort(turn, &mut soldiers, &enemies);
        let seeker = self.seek(turn, home, &soldiers, &enemies);
        soldiers.retain(|u| !self.war.seekers.contains_key(&u.id()));
        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.sent.retain(|id, _| alive.contains(id) || self.war.escorts.contains(id));
        self.war.feared.retain(|_, (until, _)| *until > turn.now);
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
            .filter(|b| near(b.center(), home, 70)
                && (trains(b.kind()) || fort(b.kind())
                    || matches!(b.kind(), B::LumberCamp | B::MiningCamp | B::Mill)))
            .map(|b| b.center())
            .collect();
        // A remote camp or Dock is only worth a fight that is won: a guard of twenty once walked
        // forty tiles to a Dock, met fifty and left two towns open.
        let core: Vec<TileCoord> = world.my_buildings(None).iter()
            .filter(|b| matches!(b.kind(), B::TownCenter | B::Castle) && near(b.center(), home, 70))
            .map(|b| b.center()).collect();
        let muster = self.worth(&reserve);
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), home, 28) || core.iter().any(|t| near(e.tile(), *t, 20))
                || holdings.iter().any(|t| near(e.tile(), *t, 11))
                    && self.war.strangers(e.tile(), 26, u64::MAX, turn.now, 60 * turn.hz) * 1.4 < muster)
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
        // Only who stands at home guards it: an army on its way back is not there yet.
        let mut present: Vec<Unit> =
            reserve.iter().filter(|u| near(u.tile(), home, 29)).copied().collect();
        let guard = self.worth(&present);
        self.strongpoint(turn, &reserve, &raiders, guard, danger);
        reserve.retain(|u| !self.war.entering.contains_key(&u.id()));
        present.retain(|u| !self.war.entering.contains_key(&u.id()));
        present.sort_by_key(|u| {
            let p = self.profile(u.kind());
            (!p.siege, !p.rider, std::cmp::Reverse(u.state.hp), u.id())
        });
        let coming = self.worth(&reserve);
        if let Some((_, raid, _)) = alarm && danger > coming * 1.15 + 5.0
            && self.due("relieve", turn.now, 12 * turn.hz)
        {
            let nearest = (0..HOSTS)
                .filter(|i| !fronts[*i].is_empty())
                .map(|i| (gap(mean(&fronts[i]), raid), i))
                .filter(|(far, _)| *far < 115.0 || danger > 22.0)
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, i)) = nearest {
                let mut relief = fronts[i].clone();
                relief.sort_by_key(|u| (distance_squared(u.tile(), raid), u.id()));
                let need = danger * 1.3 - coming;
                let mut worth = 0.0;
                for u in relief {
                    self.war.hosts[i].front.remove(&u.id());
                    self.war.sent.remove(&u.id());
                    reserve.push(u);
                    worth += self.profile(u.kind()).worth;
                    if worth >= need { break; }
                }
                fronts[i].retain(|u| self.war.hosts[i].front.contains(&u.id()));
            }
        }
        if !reserve.is_empty() {
            self.defend(turn, home, &reserve, &raiders, alarm.map(|a| a.1), guard, danger);
        }

        // --- Launch and reinforce.
        let age = world.economy().map(|e| e.age());
        let advanced = matches!(age, Some(Age::Castle | Age::Imperial));
        let calm = danger < 3.0;
        let ready = turn.now >= self.war.retreat_until && calm;
        let any = self.known.values().any(|k| !harmless(k.kind));
        let marching = fronts.iter().filter(|f| !f.is_empty()).count();
        let vacant = (0..HOSTS).find(|i| fronts[*i].is_empty());
        // The town never stands empty: the guard grows with the army.
        let towns = world.my_complete_buildings(Some(B::TownCenter)).len();
        let castles = world.my_complete_buildings(Some(B::Castle)).len();
        let stay = (soldiers.len() / 5 + 3 * towns.saturating_sub(castles)).clamp(8, 90);
        let candidate = vacant.and_then(|i| {
            let taken = self.taken(i);
            self.next_victim(turn, home, home, &taken).filter(|v| !taken.contains(v))
        });
        let price = candidate.map_or(0.0, |v| self.price_of_war(turn, v));
        let spare = present.len().saturating_sub(stay);
        let spare_power = self.worth(&present[..spare]);
        let safe_attack = candidate.is_none_or(|v| self.war.feared.get(&v)
            .is_none_or(|(_, need)| spare_power >= *need));
        let mut riders = 0;
        let mut rams = 0;
        for u in &present[..spare] {
            let profile = self.profile(u.kind());
            riders += usize::from(profile.rider);
            rams += usize::from(profile.siege);
        }
        if ready && safe_attack && marching == 0 {
            let breach = riders >= 10 || rams >= 2 || spare >= 55;
            let search = !any && world.seconds() >= 2100 && spare >= 25;
            if (search || advanced && breach) && spare_power >= price && spare >= 14
            {
                self.launch(turn, 0, home, &present[..spare]);
            }
        } else if ready && spare >= 6 && rams > 0
            && let Some(i) = (0..HOSTS).find(|i| self.war.hosts[*i].mood == "awaiting rams"
                && !fronts[*i].is_empty())
        {
            // Send the available rams with an escort from the reserve.
            self.war.hosts[i].front.extend(present[..6].iter().map(Unit::id));
        } else if ready && marching > 0 && spare >= (soldiers.len() / 9).max(18) {
            // Reinforce the most outmatched front, but only one that wins with this help: small
            // lots sent after a losing host were the parent's largest waste of soldiers.
            let mut shortfall = (0.0, 0);
            let mut winning = Vec::new();
            for (i, front) in fronts.iter().enumerate().filter(|(_, f)| !f.is_empty()) {
                let opposition = self.war.hosts[i].victim.map_or(0.0, |v| self.rival_strength(turn, v));
                let ours = self.worth(front);
                let (lost, won) = self.ledger.exchange(i, turn.now, 90 * turn.hz);
                if ours + spare_power < opposition * 1.2 || lost > 15.0 && lost > won * 1.3 {
                    continue;
                }
                winning.push(i);
                let missing = (opposition * 1.35).max(45.0) - ours;
                if missing > shortfall.0 {
                    shortfall = (missing, i);
                }
            }
            let another = candidate.is_some() && safe_attack && spare >= 42 && spare_power > 70.0
                && spare_power >= price && (riders >= 12 || rams >= 2 || spare >= 60);
            if shortfall.0 > 0.0 {
                let go = present[..spare].iter().map(Unit::id);
                self.war.hosts[shortfall.1].front.extend(go);
            } else if let Some(i) = vacant.filter(|_| another) {
                self.launch(turn, i, home, &present[..spare]);
            } else if (candidate.is_none() || !safe_attack)
                && let Some(i) = winning.into_iter().min_by_key(|i| (fronts[*i].len(), *i))
            {
                self.war.hosts[i].front.extend(present[..spare].iter().map(Unit::id));
            }
        }

        let lead = (turn.now / (turn.hz / 2).max(1)) as usize % HOSTS;
        for offset in 0..HOSTS {
            let i = (lead + offset) % HOSTS;
            let front = &fronts[i];
            if !front.is_empty() {
                let others = self.taken(i);
                let mut host = std::mem::take(&mut self.war.hosts[i]);
                host.index = i;
                let place = self.campaign(turn, home, &mut host, &others, front, &enemies);
                host.place = if host.front.is_empty() { None } else { Some(place) };
                self.war.hosts[i] = host;
            }
        }
        self.look(turn, home, seeker, spy.map(|u| u.tile()), alarm.map(|a| a.1));
    }

    fn launch(&mut self, turn: &Turn<'_>, i: usize, home: TileCoord, units: &[Unit]) {
        self.war.launches += 1;
        self.ledger.forget(i);
        let victim = self.next_victim(turn, home, home, &self.taken(i));
        self.war.hosts[i] = Host {
            front: units.iter().map(|u| u.id()).collect(),
            victim,
            heart: turn.now,
            mood: "leaving",
            ..Host::default()
        };
        eprintln!("{}s host {i} marches with {} at {victim:?}", turn.world.seconds(), units.len());
    }

    /// Small groups of foot archers turn a shelter into a static defence until
    /// enough troops arrive to fight in the open.
    fn strongpoint(&mut self, turn: &mut Turn<'_>, reserve: &[Unit], raiders: &[Unit], guard: f64, danger: f64) {
        self.war.entering.retain(|_, until| *until > turn.now);
        if !self.due("strongpoint", turn.now, 5 * turn.hz) {
            return;
        }
        let world = turn.world;
        let mut forts: Vec<_> = world.my_complete_buildings(Some(B::TownCenter));
        forts.extend(world.my_complete_buildings(Some(B::WatchTower)));
        forts.extend(world.my_complete_buildings(Some(B::GuardTower)));
        forts.extend(world.my_complete_buildings(Some(B::Castle)));
        for fort in forts {
            let at = fort.center();
            let danger_here = raiders.iter().filter(|e| near(e.tile(), at, 22)
                && !rules::unit_profile(e.kind()).siege).count();
            let bowmen: Vec<_> = fort.garrison().iter()
                .filter(|g| matches!(rules::unit_profile(g.kind).line, UnitKind::Archer | UnitKind::Skirmisher))
                .collect();
            if danger_here == 0 || guard > danger * 1.65 {
                for g in bowmen {
                    self.send(turn, Order::Ungarrison { building: fort.id(), unit: Some(g.id) }, Ask::Other("release guard"));
                }
                continue;
            }

            let spare = usize::from(fort.garrison_capacity()).saturating_sub(fort.garrison().len());
            let wanted = 4_usize.saturating_sub(bowmen.len()).min(spare);
            if danger_here < 3 || wanted == 0 || guard > danger * 1.3
                || (self.belled && turn.now < self.bell_at + 12 * turn.hz)
            {
                continue;
            }
            let mut candidates: Vec<_> = reserve.iter().filter(|u| near(u.tile(), at, 12)
                && !self.war.entering.contains_key(&u.id())
                && matches!(rules::unit_profile(u.kind()).line, UnitKind::Archer | UnitKind::Skirmisher))
                .collect();
            candidates.sort_by_key(|u| (distance_squared(u.tile(), at), u.id()));
            let units: Vec<_> = candidates.into_iter().take(wanted).map(|u| u.id()).collect();
            if !units.is_empty() {
                for id in &units {
                    self.war.entering.insert(*id, turn.now + 12 * turn.hz);
                }
                self.send(turn, Order::GarrisonSelection { units, building: fort.id() }, Ask::Other("shelter guard"));
            }
        }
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
            // Against far more, gather where most of us are instead of arriving one by one.
            let rally = if danger > guard * 1.6 && !reserve.is_empty() { mean(reserve) } else { alarm };
            let anchor = world.my_buildings(None).iter()
                .filter(|b| b.complete() && fort(b.kind()))
                .min_by_key(|b| (distance_squared(b.center(), rally), b.id()))
                .map_or(home, |b| b.center());
            let close: Vec<_> = raiders.iter().filter(|e| near(e.tile(), anchor, 10)).copied().collect();
            (self.fight(turn, reserve, &close, 10), toward(anchor, alarm, 4), false)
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

    /// While no enemy building is known, up to twelve soldiers go to unseen corners, each alone,
    /// and the view visits them in turn. Enemy units met far from home show where to look next.
    /// Returns what the view should show.
    fn seek(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        soldiers: &[Unit],
        enemies: &[Unit],
    ) -> Option<TileCoord> {
        let blind =
            !self.known.iter().any(|(id, k)| !harmless(k.kind) && !self.bad_target(*id));
        let big = (0..HOSTS).max_by_key(|i| self.war.hosts[*i].front.len()).unwrap_or(0);
        if !blind || self.war.hosts[big].front.len() < 24 {
            // Back to the army, which needs everybody now.
            let back: Vec<EntityId> = self.war.seekers.keys().copied().collect();
            self.war.seekers.clear();
            if !self.war.hosts[big].front.is_empty() {
                self.war.hosts[big].front.extend(back);
            }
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
        let wanted = (self.war.hosts[big].front.len() / 10).clamp(6, 12);
        if self.war.seekers.len() < wanted {
            // Riders are the fastest eyes.
            let mut eyes: Vec<(bool, EntityId, TileCoord)> = Vec::new();
            for u in soldiers {
                let p = self.profile(u.kind());
                if !p.siege
                    && !self.war.seekers.contains_key(&u.id())
                    && self.war.hosts[big].front.contains(&u.id())
                {
                    eyes.push((!p.rider, u.id(), u.tile()));
                }
            }
            eyes.sort_by_key(|(slow, id, _)| (*slow, *id));
            for (_, id, tile) in eyes.into_iter().take(wanted - self.war.seekers.len()) {
                self.war.hosts[big].front.remove(&id);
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

    /// Whom to attack: near, able to train, weak, not feared, not another host's.
    fn next_victim(&self, turn: &Turn<'_>, from: TileCoord, home: TileCoord, others: &[u64]) -> Option<u64> {
        let mut burden: BTreeMap<u64, f64> = BTreeMap::new();
        for k in self.known.values() {
            *burden.entry(k.owner).or_default() += if k.kind == B::Castle { 25.0 } else { 0.0 };
        }
        for (owner, weight) in &mut burden {
            *weight = (*weight + self.rival_strength(turn, *owner) * 0.4).min(200.0)
                - (self.ledger.opening(*owner, turn.now, turn.hz) * 3.0).min(90.0);
        }
        self.known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_target(**id))
            .map(|(_, k)| {
                let mut score = gap(k.center(), from) + 0.5 * gap(k.center(), home);
                score += burden.get(&k.owner).copied().unwrap_or(0.0);
                if self.war.feared.contains_key(&k.owner) {
                    score += 250.0;
                }
                // Each host its own realm, as long as there is another one: with a small penalty
                // 320 soldiers went after one victim and no second host was ever sent.
                if others.contains(&k.owner) {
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
            let survivors = self.war.prey.values().any(|(tile, seen, owner)| {
                *owner == victim && near(*tile, from, 42) && turn.now < *seen + 90 * turn.hz
            });
            if (rest(false) || survivors) && turn.now < host.heart + 210 * turn.hz {
                return;
            }
            eprintln!("{}s victim {victim} can train nobody that we know", turn.world.seconds());
        }
        host.victim = self.next_victim(turn, from, home, others);
        host.heart = turn.now;
    }

    /// The victim's next building: what trains units long before houses.
    fn choose(&self, host: &Host, from: TileCoord, strong: bool, breach_castle: bool) -> Option<(EntityId, Known)> {
        let shooters: Vec<TileCoord> = self.known.values()
            .filter(|k| fort(k.kind) && (!strong || k.kind == B::Castle && !breach_castle))
            .map(Known::center).collect();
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
        let root = (front.len() as f64).sqrt() as i32;
        let cluster = (7 + root / 2).clamp(12, 24);
        let lonely = |at: TileCoord| {
            sample.iter().filter(|o| near(**o, at, cluster)).count() * 3 < sample.len()
        };
        let leader = front
            .iter()
            .min_by_key(|u| (lonely(u.tile()), distance_squared(u.tile(), aim), u.id()))
            .map_or(home, Unit::tile);
        // Two hundred men cover more ground than fifty.
        let spread = (10 + root).clamp(18, 36);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), leader, spread));
        // The mean of a crowd round a lake lies in the lake: take the soldier nearest to it.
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
        // Strength alone does not see Castles, counters and upgrades: the exchange does.
        let (lost, won) = self.ledger.exchange(host.index, turn.now, 60 * turn.hz);
        let bleeding = lost > 18.0 && lost > 1.6 * won && lost > 0.3 * (ours + lost);
        if front.len() < 7 || bleeding || (theirs > 6.0 && (ours + late_worth * 0.5) < 0.8 * theirs) {
            eprintln!(
                "{}s retreat, {ours:.1} against {theirs:.1}, lost {lost:.1} won {won:.1}, front {}",
                world.seconds(),
                front.len()
            );
            if let Some(victim) = host.victim.take() {
                let need = (theirs * 1.4).max((ours + late_worth + lost) * 1.6);
                self.war.feared.insert(victim, (turn.now + 800 * turn.hz, need));
            }
            self.ledger.forget(host.index);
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
                        self.war.feared.insert(victim, (turn.now + 300 * turn.hz, f64::INFINITY));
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
        let mut riders = 0;
        let mut knights = 0;
        for u in &group {
            let p = self.profile(u.kind());
            if p.siege {
                rams.push(*u);
            }
            riders += usize::from(p.rider);
            knights += usize::from(p.line == UnitKind::Knight);
        }
        // Knights hack a Town Center down in half a minute; a few bows only die under it.
        let strong = riders >= 12 || group.len() >= 40 || (rams.len() >= 2 && group.len() >= 14);
        let engaged = self.fight(turn, &group, &close, 12);
        let mut free: Vec<Unit> =
            group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();

        let breach_castle = rams.len() >= 2 || knights >= 24;
        let mut target = self.choose(host, center, strong, breach_castle);
        if let Some((id, k)) = target
            && stuck(host, turn.now, turn.hz, id, gap(center, k.center()) as i64, !engaged.is_empty())
        {
            eprintln!("{}s stalled on {:?} at {:?}", world.seconds(), k.kind, k.center());
            self.bad_targets.insert(id, turn.now + 240 * turn.hz);
            target = self.choose(host, center, strong, breach_castle);
        }
        if turn.now < host.storm {
            let close = self
                .known
                .iter()
                .filter(|(id, k)| {
                    near(k.center(), center, 17)
                        && !matches!(k.kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
                        && (k.kind != B::Castle || breach_castle)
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
        let game = self
            .war
            .prey
            .values()
            .filter(|(_, _, owner)| host.victim.is_none_or(|v| v == *owner))
            .map(|(tile, _, _)| *tile)
            .filter(|t| near(*t, center, 42))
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
            let redoubt = self.known.values().filter(|k|
                Some(k.owner) == host.victim && k.kind == B::Castle && near(k.center(), center, 32))
                .min_by_key(|k| distance_squared(k.center(), center));
            if !breach_castle && let Some(fort) = redoubt {
                let post = self.standable(world, toward(fort.center(), center, 14));
                let post = self.reach(turn, center, post, fort.center());
                self.march(turn, &free, post, 4, false);
                host.mood = "awaiting rams";
                return center;
            }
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
        if shown && near(k.center(), center, spread) {
            host.mood = "siege";
            let screened = fort(k.kind) && !rams.is_empty()
                && (k.kind == B::Castle || riders < 12);
            let mut hands = Vec::new();
            let mut escort = Vec::new();
            for u in &free {
                if screened && !self.profile(u.kind()).siege {
                    escort.push(*u);
                } else if u.state.attack_target != Some(id)
                    && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                {
                    hands.push(u.id());
                }
            }
            if !escort.is_empty() {
                let post = self.standable(world, toward(k.center(), center, 13));
                self.march(turn, &escort, post, 3, false);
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
        let post = self.standable(world, k.center());
        let leg = if straggling {
            center
        } else if world.land_reachable(center, post) {
            // A straight line can end in a cul-de-sac: the formation knows the way round.
            post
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
                    if let Some(enemy) = self.war.profiles.get(&(e.kind() as u16)) {
                        if p.line == UnitKind::Spearman && enemy.rider
                            || p.line == UnitKind::Skirmisher && enemy.ranged
                        {
                            s -= 4.5;
                        } else if p.rider && enemy.line == UnitKind::Spearman {
                            s += 4.0;
                        }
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
        // The largest volleys first: three hosts share the orders of one decision.
        let mut volleys: Vec<_> = volleys.into_iter().collect();
        volleys.sort_by_key(|(id, units)| (std::cmp::Reverse(units.len()), *id));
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
            for part in units.chunks(60) {
                // Beyond the limit of one decision an order would be lost and yet remembered.
                if turn.sent >= 46 {
                    return;
                }
                for id in part {
                    self.war.sent.insert(*id, (to, turn.now));
                }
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
        if gathering || units.is_empty() {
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

    /// Lay a bridge from the bank near `at` toward the goal, and finish the one begun.
    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if !self.due("bridge", turn.now, 14 * turn.hz) {
            return;
        }
        let world = turn.world;
        let bank = world.land_frontier(at, goal).unwrap_or(at);
        let mut hands: Vec<Unit> = world.my_units(Some(UnitKind::Villager)).into_iter()
            .filter(|v| v.alive() && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                && !self.moving_to_shelter.contains_key(&v.id())
                && !turn.workers_ordered.contains(&v.id())).collect();
        let open = world.my_buildings(Some(B::Bridge)).into_iter()
            .find(|b| !b.complete() && near(b.center(), bank, 18));
        if let Some(span) = open {
            if self.due("span", turn.now, 36 * turn.hz) {
                hands.sort_by_key(|v| (distance_squared(v.tile(), span.center()), v.id()));
                let builders: Vec<EntityId> = hands.iter().take(6).map(Unit::id).collect();
                if !builders.is_empty() {
                    let order = Order::Construct { builders, building: span.id() };
                    self.send(turn, order, Ask::Other("span"));
                }
            }
            return;
        }
        let occupants = world.my_units(None);
        let Some((from, to)) = world
            .find_bridge_site(bank, goal)
            .or_else(|| world.find_bridge_site(at, goal))
            .filter(|(from, to)| {
                let area = span_area(*from, *to);
                !self.bad_sites.iter().any(|(t, _)| t == from)
                    && !occupants.iter().any(|u| u.alive() && area.contains(u.tile()))
            })
        else {
            self.ford(turn, bank, goal, false);
            return;
        };
        hands.retain(|v| !world.land_known(v.tile()) || world.land_reachable(v.tile(), from));
        hands.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = hands.iter().take(5).map(Unit::id).collect();
        self.span_order(turn, builders, from, to);
    }

    /// The narrowest water near `at` with ground behind it that nobody of ours can walk to yet.
    /// `any`: in whatever direction, for a town that is closed in on all sides.
    pub(super) fn ford(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord, any: bool) {
        let world = turn.world;
        let cost = turn.building_cost(B::Bridge);
        let widest = [(turn.bank.wood, cost.wood), (turn.bank.stone, cost.stone),
            (turn.bank.food, cost.food), (turn.bank.gold, cost.gold)]
            .into_iter().filter_map(|(stock, price)| stock.checked_div(price))
            .min().unwrap_or(40).min(40) as i32;
        if widest == 0 {
            if turn.bank.wood >= cost.wood && turn.bank.stone < cost.stone {
                self.war.bridge_stone_until = turn.now + 120 * turn.hz;
            }
            return;
        }
        let mut hands: Vec<Unit> = world.my_units(Some(UnitKind::Villager));
        hands.retain(|v| v.alive() && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
            && !self.moving_to_shelter.contains_key(&v.id()) && !turn.workers_ordered.contains(&v.id()));
        let Some(walker) = hands.iter().min_by_key(|v| (distance_squared(v.tile(), at), v.id()))
        else {
            return;
        };
        let walker = walker.tile();
        let (w, h) = world.map_size();
        let reach = if any && turn.bank.wood > 400 { 50 } else if any { 26 } else { 18 };
        let mut spans: Vec<(i32, TileCoord, TileCoord)> = Vec::new();
        for y in (at.y - reach).max(2)..(at.y + reach + 1).min(h - 2) {
            for x in (at.x - reach).max(2)..(at.x + reach + 1).min(w - 2) {
                let from = TileCoord::new(x, y);
                if !world.land_known(from) || self.bad_sites.iter().any(|(t, _)| *t == from) {
                    continue;
                }
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    for i in 1..=widest + 1 {
                        let to = TileCoord::new(x + i * dx, y + i * dy);
                        if world.known_water(to) {
                            continue;
                        }
                        if i > 1 && world.land_known(to) && (any || gap(to, goal) < gap(from, goal)) {
                            let far = if any { gap(from, at) } else { gap(to, goal) };
                            spans.push((far as i32 + i * 4, from, to));
                        }
                        break;
                    }
                }
            }
        }
        spans.sort();
        let units = world.my_units(None);
        let buildings = world.my_buildings(None);
        for (_, from, to) in spans.into_iter().take(150) {
            let span = span_area(from, to);
            let intersects = |area: aoe_sdk::TileRect| {
                span.min.x < area.max.x && area.min.x < span.max.x
                    && span.min.y < area.max.y && area.min.y < span.max.y
            };
            if !world.land_reachable(walker, from)
                || world.land_reachable(from, to)
                || units.iter().any(|u| u.alive() && span.contains(u.tile()))
                || buildings.iter().any(|b| intersects(b.footprint()))
                || self.known.values().any(|b| intersects(b.area))
                || !world.resources_in(None, span).is_empty()
            {
                continue;
            }
            hands.retain(|v| world.land_reachable(v.tile(), from));
            hands.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), from), v.id()));
            let builders: Vec<EntityId> = hands.iter().take(5).map(Unit::id).collect();
            self.span_order(turn, builders, from, to);
            return;
        }
    }

    fn span_order(&mut self, turn: &mut Turn<'_>, builders: Vec<EntityId>, from: TileCoord, to: TileCoord) {
        let water = from.x.abs_diff(to.x).max(from.y.abs_diff(to.y)).saturating_sub(1);
        let unit = turn.building_cost(B::Bridge);
        let cost = aoe_sdk::Stockpile {
            food: unit.food * water,
            wood: unit.wood * water,
            gold: unit.gold * water,
            stone: unit.stone * water,
        };
        if !builders.is_empty() && turn.bank.stone < cost.stone {
            self.war.bridge_stone_until = turn.now + 120 * turn.hz;
        }
        if !builders.is_empty() && turn.pay(cost) {
            turn.workers_ordered.extend(builders.iter().copied());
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
                let seen = u64::from(self.war.swept.get(&tile).is_some_and(|until| *until > turn.now)) * 2200;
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
        for (_, tile) in spots.into_iter().take(10) {
            self.war.swept.insert(tile, turn.now + 150 * turn.hz);
            let edge = if world.land_reachable(from, tile) {
                Some(tile)
            } else {
                world.land_frontier(from, tile)
            };
            let Some(goal) = edge.and_then(|t| self.standable_from(world, t, Some(from))) else {
                continue;
            };
            if near(goal, from, 4)
                || (goal != tile && self.war.swept.get(&goal).is_some_and(|until| *until > turn.now))
            {
                continue;
            }
            if edge != Some(tile) {
                self.war.shores.push((goal, tile));
                if self.war.shores.len() > 32 {
                    self.war.shores.remove(0);
                }
            }
            self.war.swept.insert(goal, turn.now + 75 * turn.hz);
            return Some(goal);
        }
        None
    }

    fn navy(&mut self, turn: &mut Turn<'_>, fleet: &[Unit], enemies: &[Unit]) {
        if fleet.is_empty() || !self.due("navy", turn.now, 6 * turn.hz) { return; }
        let world = turn.world;
        let center = mean(fleet);
        if let Some(e) = enemies.iter().filter(|e| near(e.tile(), center, 12))
            .min_by_key(|e| (distance_squared(center, e.tile()), e.id()))
        {
            let target = e.id();
            let units = fleet.iter()
                .filter(|u| u.state.attack_target != Some(target)).map(Unit::id).collect();
            self.strike(turn, units, target, false);
            return;
        }
        let dock = self.known.iter().filter(|(id, k)| k.kind == B::Dock && !self.bad_target(**id))
            .min_by_key(|(id, k)| (distance_squared(center, k.center()), **id))
            .map(|(id, k)| (*id, *k));
        let Some((id, k)) = dock else { return };
        if world.building(id).is_some_and(|b| b.visible) && near(center, k.center(), 18) {
            let units = fleet.iter().filter(|u| u.state.attack_target != Some(id)).map(Unit::id).collect();
            self.strike(turn, units, id, true);
        } else if self.war.fleet_goal.is_none_or(|(old, until)| old != id || turn.now >= until) {
            let at = k.center();
            let goal = (-6..=6).flat_map(|x| (-6..=6).map(move |y| TileCoord::new(at.x+x, at.y+y)))
                .filter(|t| world.known_water(*t) && !k.area.contains(*t) && !self.bad_goals.contains_key(t))
                .min_by_key(|t| (distance_squared(*t, center), *t));
            if let Some(to) = goal {
                self.war.fleet_goal = Some((id, turn.now + 26 * turn.hz));
                for ship in fleet {
                    self.send(turn, Order::Move { unit: ship.id(), to }, Ask::Goal(to));
                }
            }
        }
    }

    /// The rider circles the town for sheep, then goes to where enemies are likely.
    fn scout(&mut self, turn: &mut Turn<'_>, scout: Unit, home: TileCoord) {
        let world = turn.world;
        if world.seconds() < 240 && scout.kind() == UnitKind::Scout && Some(scout.id()) == self.scout_id {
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
        // From minute 22 on every second ride goes to the edge of a rival's town, just outside its
        // arrows: a campaign is only as good as the last look at its victim.
        self.war.rides += 1;
        if world.seconds() > 1300 && self.war.rides % 2 == 0
            && let Some(town) = self.whom_to_watch(home)
            && let Some(to) = self.standable_from(world, toward(town, at, 13), Some(at))
        {
            let walk = gap(at, to) as u64;
            self.war.scout_goal = Some((to, turn.now + (20 + walk) * turn.hz));
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
            return;
        }
        if let Some(to) = self.unseen(turn, at) {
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
        raid: Option<TileCoord>,
    ) {
        if !self.due("look", turn.now, 2 * turn.hz + turn.hz / 2) {
            return;
        }
        self.war.looking += 1;
        let slot = self.war.looking % 8;
        let fields: Vec<TileCoord> = self.war.hosts.iter().filter_map(|h| h.place).collect();
        let hit = raid.is_some() || self.home_hit > 0 && turn.now < self.home_hit + 12 * turn.hz;
        let tile = if slot % 4 == 0 {
            home
        } else if hit && slot % 2 == 0 {
            raid.or(self.hit_tile).unwrap_or(home)
        } else if let Some(at) = seeker {
            at
        } else if slot == 3 && !hit && let Some(spy) = spy {
            spy
        } else if !fields.is_empty() {
            self.war.field_view += 1;
            fields[self.war.field_view % fields.len()]
        } else if hit || turn.world.seconds() <= 80 {
            home
        } else {
            spy.unwrap_or(home)
        };
        turn.orders.focus_view(Some(tile));
    }
}

fn span_area(from: TileCoord, to: TileCoord) -> aoe_sdk::TileRect {
    aoe_sdk::TileRect::new(
        TileCoord::new(from.x.min(to.x), from.y.min(to.y)),
        TileCoord::new(from.x.max(to.x) + 1, from.y.max(to.y) + 1),
    )
}

/// Walking back and forth at a river is movement but no progress: only a new best distance counts.
fn stuck(host: &mut Host, now: u64, hz: u64, id: EntityId, distance: i64, fighting: bool) -> bool {
    if let Some((last, best, since)) = host.anchor
        && last == id
        && best <= distance + 3
        && !fighting
    {
        // A Castle takes rams some minutes.
        let patience = if host.mood == "siege" { 260 } else { 110 };
        if now > since + patience * hz {
            host.anchor = None;
            return true;
        }
    } else {
        host.anchor = Some((id, distance, now));
    }
    false
}
