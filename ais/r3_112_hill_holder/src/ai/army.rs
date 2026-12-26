//! Up to five hosts, each on its own realm until nobody of it is left, and a guard for every base.
//! All of them fight for the ground: before a battle a host takes the best slope within reach and
//! lets the enemy climb to it, before a town it stands above it for a while so that his army comes
//! out and dies on the hill, and only then it pushes on to the last building.
//! (Hosts, bases and sieges after Storm and Tide, r3_087 and r3_109.)
use super::{Ai, Ask, Known, Turn, gap, near, toward};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind, UnitTask,
    Visibility, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Units in one group order.
const CHUNK: usize = 40;
const HOSTS: usize = 5;
/// A host of this size is two hosts.
const SPLIT: usize = 150;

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
    /// The target, the nearest we ever were to it, and since when we get no nearer.
    anchor: Option<(EntityId, i64, u64)>,
    /// Where the host stands without breaking anything, and since when.
    halt: Option<(TileCoord, u64)>,
    /// The next leg of the road: for which goal, where to, and until when it holds.
    leg: Option<(TileCoord, TileCoord, u64)>,
    /// Until when it breaks any building close by.
    storm: u64,
    /// Since when it waits for stragglers.
    waiting: Option<u64>,
    /// The slope it holds, and until when.
    stand: Option<(TileCoord, u64)>,
    /// No new slope before this.
    stand_next: u64,
    /// The realm above whose town it has already stood, and until when that counts.
    drawn: Option<(u64, u64)>,
    place: Option<TileCoord>,
    spot: usize,
    best: i64,
    since: u64,
    mood: &'static str,
}

#[derive(Default)]
pub struct War {
    hosts: [Host; HOSTS],
    /// Home first, then every Town Center far from it.
    pub bases: Vec<TileCoord>,
    launches: u32,
    retreat_until: u64,
    /// Realms that beat a host: until when another victim is preferred.
    feared: BTreeMap<u64, u64>,
    /// Realms that beat a host: how strong we must be before we come again, and until when.
    beaten: BTreeMap<u64, (f64, u64)>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    /// The rider who looks for enemies; never part of the army.
    pub spy: Option<EntityId>,
    scout_goal: Option<(TileCoord, u64)>,
    /// Soldiers who look for enemies one by one, with goal and patience.
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    /// The farthest place where an enemy unit was met while no building is known.
    trail: Option<(TileCoord, u64)>,
    /// The last raid on each base: how strong, where, when.
    alarms: BTreeMap<TileCoord, (f64, TileCoord, u64)>,
    /// The slope each base is held from: for which enemy place, where, until when.
    posts: BTreeMap<TileCoord, (TileCoord, TileCoord, u64)>,
    /// By the number of the kind: asked thousands of times in a decision.
    profiles: Vec<Option<Profile>>,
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
                let at = h.place.map_or((0, 0), |p| (p.x, p.y));
                format!("host {} at {at:?} on {:?} {}", h.front.len(), h.victim, h.mood)
            })
            .collect();
        format!(
            "bases {} launches {} seekers {} | {} |",
            self.bases.len(),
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

    pub fn idle(&self) -> bool {
        self.hosts.iter().all(|h| h.front.is_empty())
    }

    pub fn fears(&self, owner: u64) -> bool {
        self.feared.contains_key(&owner)
    }

    pub fn forget(&mut self, id: EntityId) {
        self.sent.remove(&id);
    }
}

/// Who stands in front: neither bow nor ram nor spear.
fn blade(p: &Profile) -> bool {
    !p.ranged && !p.siege && !p.naval && p.line != UnitKind::Spearman
}

pub fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

pub fn fort(kind: B) -> bool {
    super::volley::arrows(kind) > 0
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

fn nearest(bases: &[TileCoord], tile: TileCoord) -> usize {
    (0..bases.len()).min_by_key(|i| (distance_squared(bases[*i], tile), *i)).unwrap_or(0)
}

impl Ai {
    /// The public tables are searched on every question, so the answers are kept.
    pub fn profile(&mut self, kind: UnitKind) -> Profile {
        let slot = usize::from(kind as u16);
        if self.war.profiles.len() <= slot {
            self.war.profiles.resize(slot + 1, None);
        }
        *self.war.profiles[slot].get_or_insert_with(|| {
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
            Profile {
                line: p.line,
                siege: p.siege,
                naval: p.naval,
                // Every blade has a range of 1 in these tables.
                ranged: p.range >= 3,
                rider,
                worth: if price > 0 { f64::from(price) / 70.0 * edge } else { 1.0 },
            }
        })
    }

    pub fn worth(&mut self, units: &[Unit]) -> f64 {
        units
            .iter()
            .map(|u| self.profile(u.kind()).worth * (0.3 + 0.7 * f64::from(u.health())))
            .sum()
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
        let mut soldiers: Vec<Unit> = turn
            .units
            .iter()
            .filter(|u| u.is_military() || u.kind() == rider)
            .copied()
            .collect();
        soldiers.retain(|u| !self.profile(u.kind()).naval);
        if world.seconds() < 60 && self.war.spy.is_none() {
            self.war.spy = soldiers.iter().find(|u| u.kind() == rider).map(Unit::id);
        }
        let mut spy = soldiers.iter().find(|u| Some(u.id()) == self.war.spy).copied();
        if spy.is_none() && self.known.is_empty() && soldiers.len() >= 4 {
            // One soldier takes the dead Scout's place while no enemy is known.
            spy = soldiers.iter().find(|u| !self.profile(u.kind()).siege).copied();
            self.war.spy = spy.map(|u| u.id());
        }
        soldiers.retain(|u| Some(u.id()) != self.war.spy && u.kind() != UnitKind::Scout);
        let mut enemies: Vec<Unit> = turn.enemies.to_vec();
        enemies.retain(|e| !self.profile(e.kind()).naval);
        self.watch_prey(turn, &soldiers, &enemies);
        if let Some(spy) = spy {
            self.scout(turn, home, spy);
        }

        // --- Our bases.
        let mut bases = vec![home];
        for b in world.my_buildings(Some(B::TownCenter)) {
            if b.complete() && bases.iter().all(|t| !near(*t, b.center(), 40)) {
                bases.push(b.center());
            }
        }
        self.war.bases = bases.clone();
        self.war.alarms.retain(|_, (_, _, at)| turn.now < *at + 14 * turn.hz);

        // --- Who is where.
        let seeker = self.seek(turn, home, &soldiers, &enemies);
        soldiers.retain(|u| !self.war.seekers.contains_key(&u.id()));
        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.sent.retain(|id, _| alive.contains(id));
        self.war.feared.retain(|_, until| *until > turn.now);
        self.war.beaten.retain(|_, (_, until)| *until > turn.now);
        self.pack.band.retain(|id| alive.contains(id));
        let mut fronts: [Vec<Unit>; HOSTS] = Default::default();
        for (host, front) in self.war.hosts.iter_mut().zip(fronts.iter_mut()) {
            host.front.retain(|id| alive.contains(id));
            front.extend(soldiers.iter().filter(|u| host.front.contains(&u.id())));
        }
        // Whoever was trained nearer to a host than to a town of ours walks straight to it.
        let places: Vec<(usize, TileCoord)> = (0..HOSTS)
            .filter(|i| fronts[*i].len() >= 12)
            .filter_map(|i| self.war.hosts[i].place.map(|p| (i, p)))
            .collect();
        if !places.is_empty() && turn.now >= self.war.retreat_until {
            for u in &soldiers {
                let at = u.tile();
                if self.pack.band.contains(&u.id())
                    || self.war.hosts.iter().any(|h| h.front.contains(&u.id()))
                {
                    continue;
                }
                let town = gap(bases[nearest(&bases, at)], at);
                let best = places.iter().min_by_key(|(_, p)| distance_squared(*p, at));
                if let Some((i, p)) = best
                    && town > 40.0
                    && gap(*p, at) < 0.8 * town
                    && near(*p, at, 90)
                {
                    self.war.hosts[*i].front.insert(u.id());
                    fronts[*i].push(*u);
                }
            }
        }
        let mut band: Vec<Unit> = Vec::new();
        let mut groups: Vec<Vec<Unit>> = vec![Vec::new(); bases.len()];
        for u in &soldiers {
            if self.pack.band.contains(&u.id()) {
                band.push(*u);
            } else if !self.war.hosts.iter().any(|h| h.front.contains(&u.id())) {
                groups[nearest(&bases, u.tile())].push(*u);
            }
        }

        // --- Each base is held by its own guard.
        let middle = |r: &aoe_sdk::TileRect| {
            TileCoord::new((r.min.x + r.max.x) / 2, (r.min.y + r.max.y) / 2)
        };
        let holdings: Vec<(TileCoord, usize)> = self
            .walls
            .iter()
            .map(|r| (middle(r), nearest(&bases, middle(r))))
            .filter(|(at, i)| near(*at, bases[*i], 45))
            .collect();
        let mut raiders: Vec<Vec<Unit>> = vec![Vec::new(); bases.len()];
        let cell = |t: TileCoord| (t.x.div_euclid(12), t.y.div_euclid(12));
        let mut yards: BTreeMap<(i32, i32), Vec<(TileCoord, usize)>> = BTreeMap::new();
        for h in &holdings {
            yards.entry(cell(h.0)).or_default().push(*h);
        }
        for e in enemies.iter().take(300) {
            let (cx, cy) = cell(e.tile());
            let by = (cy - 1..=cy + 1)
                .flat_map(|y| (cx - 1..=cx + 1).map(move |x| (x, y)))
                .filter_map(|c| yards.get(&c))
                .flatten()
                .find(|(at, _)| near(*at, e.tile(), 11))
                .map(|(_, i)| *i)
                .or_else(|| bases.iter().position(|b| near(*b, e.tile(), 28)));
            if let Some(i) = by {
                raiders[i].push(*e);
            }
        }
        let mut dangers = Vec::new();
        let mut guards = Vec::new();
        let mut presents: Vec<Vec<Unit>> = Vec::new();
        for (i, base) in bases.iter().enumerate() {
            let armed: Vec<Unit> =
                raiders[i].iter().filter(|e| e.is_military()).copied().collect();
            let seen = self.worth(&armed);
            if seen > 0.0 {
                self.war.alarms.insert(*base, (seen, mean(&armed), turn.now));
            }
            // What was at the gate a moment ago still is, also when the view is elsewhere.
            let alarm = self.war.alarms.get(base).copied();
            let danger = alarm.map_or(0.0, |a| a.0);
            // Only who stands there guards it: an army on its way back is not there yet.
            let present: Vec<Unit> =
                groups[i].iter().filter(|u| near(u.tile(), *base, 45)).copied().collect();
            let guard = self.worth(&present);
            let coming = self.worth(&groups[i]);
            // Starving another town is worth nothing while our own burns.
            if (danger > 12.0 || danger > coming * 1.1 + 5.0)
                && !band.is_empty()
                && soldiers.len() < 160
                && near(mean(&band), *base, 170)
            {
                eprintln!("{}s storm of {} called home", world.seconds(), band.len());
                self.pack.band.clear();
                self.pack.rest_until = turn.now + 120 * turn.hz;
                band.clear();
            }
            if danger > coming * 1.1 + 5.0 {
                let reach = if i == 0 { 150.0 } else { 70.0 };
                let help = (0..HOSTS)
                    .filter(|h| !fronts[*h].is_empty())
                    .map(|h| (gap(mean(&fronts[h]), *base), h))
                    .filter(|(far, _)| *far < 60.0 || (*far < reach && danger > 14.0))
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                if let Some((far, h)) = help {
                    self.recall(turn, h, &mut fronts[h], *base, danger - coming, far);
                }
            }
            if !groups[i].is_empty() {
                let group = std::mem::take(&mut groups[i]);
                self.defend(turn, *base, &group, &raiders[i], alarm.map(|a| a.1), guard, danger);
                groups[i] = group;
            }
            dangers.push(danger);
            guards.push(guard);
            presents.push(present);
        }

        // --- The storm lives in the nearest enemy's fields until a host comes for that town.
        let wild = self.run_pack(turn, home, &band, &enemies);
        self.muster(turn, home, &presents[0], dangers[0]);
        if let Some(at) = wild {
            for host in &mut self.war.hosts {
                if !host.front.is_empty() && host.place.is_some_and(|p| near(p, at, 24)) {
                    host.front.append(&mut self.pack.band);
                }
            }
        }

        // --- Launch and reinforce, from every base.
        let away: usize = fronts.iter().map(Vec::len).sum();
        let trouble = dangers.iter().copied().fold(0.0, f64::max);
        for i in 0..bases.len() {
            if dangers[i] < 3.0 && trouble < 15.0 && turn.now >= self.war.retreat_until {
                // The towns never stand empty: the guard grows with the army.
                let stay = if i == 0 { (away / 7).clamp(6, 40) } else { 5 };
                let (present, guard) = (&presents[i], guards[i]);
                self.levy(turn, i, bases[i], present, guard, stay, &fronts);
            }
        }
        self.split(turn, home, &fronts);

        for (i, front) in fronts.iter().enumerate() {
            if !front.is_empty() && !self.war.hosts[i].front.is_empty() {
                let others = self.taken(i);
                let mut host = std::mem::take(&mut self.war.hosts[i]);
                let place = self.campaign(turn, home, &mut host, &others, front, &enemies);
                host.place = if host.front.is_empty() { None } else { Some(place) };
                self.war.hosts[i] = host;
            }
        }
        self.look(turn, home, seeker, wild, spy.map(|u| u.tile()), dangers[0] > 0.0);
    }

    /// A raid calls back only the men it needs, when enough are left to go on with the war.
    fn recall(
        &mut self,
        turn: &Turn<'_>,
        h: usize,
        front: &mut Vec<Unit>,
        base: TileCoord,
        need: f64,
        far: f64,
    ) {
        let whole = self.worth(front);
        front.sort_by_key(|u| (distance_squared(u.tile(), base), u.id()));
        let mut sum = 0.0;
        let mut go = 0;
        for u in front.iter() {
            if sum > need * 1.4 + 6.0 {
                break;
            }
            sum += self.profile(u.kind()).worth;
            go += 1;
        }
        if whole - sum < 45.0 {
            go = front.len();
        }
        eprintln!(
            "{}s {go} of host {h} ({}) called home from {far:.0} tiles",
            turn.world.seconds(),
            front.len()
        );
        for u in front.drain(..go) {
            self.war.sent.remove(&u.id());
            self.war.hosts[h].front.remove(&u.id());
        }
        if front.is_empty() {
            self.war.hosts[h] = Host::default();
        }
        // Nobody leaves again before that raid is over.
        self.war.retreat_until = turn.now + 40 * turn.hz;
    }

    /// What a base does with the soldiers who stand there: the first march, a new host for a
    /// realm nobody of ours fights yet, or a wave for a host in the field.
    #[allow(clippy::too_many_arguments)]
    fn levy(
        &mut self,
        turn: &Turn<'_>,
        i: usize,
        base: TileCoord,
        present: &[Unit],
        guard: f64,
        stay: usize,
        fronts: &[Vec<Unit>; HOSTS],
    ) {
        if present.len() < 12 {
            return;
        }
        let world = turn.world;
        let age = world.economy().map(|e| e.age());
        let advanced = matches!(age, Some(Age::Castle | Age::Imperial));
        let vacant = (0..HOSTS).find(|h| self.war.hosts[*h].front.is_empty());
        if self.war.idle() {
            let need = 55.0;
            let late = world.seconds() > 3000 && guard > 90.0;
            // The starved realm falls first.
            let den = self
                .pack
                .den
                .map(|(owner, _)| owner)
                .filter(|o| !self.war.beaten.contains_key(o))
                .filter(|o| self.known.values().any(|k| k.owner == *o && trains(k.kind)));
            let victim = den.or_else(|| self.next_victim(base, base, &[]));
            let foe = victim.map_or(0.0, |v| self.demand(v));
            // Bows alone die under a Town Center: a small host waits for its rams.
            let mut breakers = 0;
            for u in present {
                let p = self.profile(u.kind());
                // Swords hack the gates down.
                breakers += if p.siege { 6 } else { usize::from(blade(&p)) };
            }
            // The band out there joins the host on its way.
            let band = self.pack.band.len() as f64;
            if ((advanced && guard + band * 0.7 > need && breakers >= 12)
                || guard > 1.7 * need
                || late)
                && guard > 1.1 * foe
            {
                let stay = if present.len() >= 40 { present.len() / 7 } else { 4 };
                self.launch(turn, 0, victim, &present[..present.len() - stay]);
            }
            return;
        }
        let taken = self.taken(HOSTS);
        let strong = self.war.hosts.iter().all(|h| h.front.is_empty() || h.front.len() >= 32);
        let fresh = self.next_victim(base, base, &taken).filter(|v| !taken.contains(v));
        if let (Some(slot), Some(victim), true) = (vacant, fresh, strong) {
            // The hosts abroad are strong enough: what grows here now is the next one.
            let bar = if i == 0 { 80.0 } else { 60.0 };
            if guard > bar && guard > 1.1 * self.demand(victim) && present.len() > stay + 24 {
                self.launch(turn, slot, Some(victim), &present[..present.len() - stay]);
            }
        } else if present.len() >= 16 + stay && guard > 36.0 {
            // Waves big enough to survive the road, to a host that is weak or near.
            let to = (0..HOSTS)
                .filter(|h| !fronts[*h].is_empty() && !self.war.hosts[*h].front.is_empty())
                .min_by_key(|h| {
                    let far = self.war.hosts[*h].place.map_or(0.0, |p| gap(p, base));
                    (fronts[*h].len() + far as usize, *h)
                });
            if let Some(h) = to {
                let go = present[..present.len() - stay].iter().map(|u| u.id());
                self.war.hosts[h].front.extend(go);
            }
        }
    }

    /// How strong whoever attacks this realm has to be: what was seen lately, or what beat us.
    fn demand(&self, owner: u64) -> f64 {
        let lesson = self.war.beaten.get(&owner).map_or(0.0, |(worth, _)| *worth);
        self.foe_strength(Some(owner)).max(lesson)
    }

    fn launch(&mut self, turn: &Turn<'_>, i: usize, victim: Option<u64>, units: &[Unit]) {
        self.war.launches += 1;
        self.war.hosts[i] = Host {
            front: units.iter().map(|u| u.id()).collect(),
            victim,
            heart: turn.now,
            mood: "leaving",
            ..Host::default()
        };
        eprintln!("{}s host {i} marches with {} at {victim:?}", turn.world.seconds(), units.len());
    }

    /// One realm at a time takes hours with twenty of them: a big host becomes two.
    fn split(&mut self, turn: &Turn<'_>, home: TileCoord, fronts: &[Vec<Unit>; HOSTS]) {
        let Some(slot) = (0..HOSTS).find(|h| self.war.hosts[*h].front.is_empty()) else {
            return;
        };
        let Some(big) = (0..HOSTS)
            .filter(|h| fronts[*h].len() >= SPLIT && self.war.hosts[*h].front.len() >= SPLIT)
            .max_by_key(|h| fronts[*h].len())
        else {
            return;
        };
        let Some(place) = self.war.hosts[big].place else { return };
        let taken = self.taken(HOSTS);
        let Some(victim) = self.next_victim(place, home, &taken).filter(|v| !taken.contains(v))
        else {
            return;
        };
        let half: Vec<Unit> = fronts[big].iter().step_by(2).copied().collect();
        if self.worth(&half) < 1.2 * self.demand(victim)
            || !self.due("split", turn.now, 45 * turn.hz)
        {
            return;
        }
        for u in &half {
            self.war.hosts[big].front.remove(&u.id());
            self.war.sent.remove(&u.id());
        }
        self.launch(turn, slot, Some(victim), &half);
    }

    /// The slope this base is held from, asked anew only now and then.
    fn post(&mut self, turn: &Turn<'_>, base: TileCoord, at: TileCoord, foe: TileCoord) -> TileCoord {
        if let Some((old, post, until)) = self.war.posts.get(&base)
            && near(*old, foe, 8)
            && *until > turn.now
        {
            return *post;
        }
        let post = self.perch(turn, at, foe, 9).unwrap_or_else(|| self.standable(turn.world, at));
        self.war.posts.insert(base, (foe, post, turn.now + 25 * turn.hz));
        post
    }

    /// The guard of one base: together under the arrows against more, on the slope before him
    /// against as many, out in the fields against few.
    #[allow(clippy::too_many_arguments)]
    fn defend(
        &mut self,
        turn: &mut Turn<'_>,
        base: TileCoord,
        group: &[Unit],
        raiders: &[Unit],
        alarm: Option<TileCoord>,
        guard: f64,
        danger: f64,
    ) {
        let world = turn.world;
        let (engaged, at, fight) = if let Some(alarm) = alarm.filter(|_| danger > guard * 1.15) {
            let close: Vec<Unit> =
                raiders.iter().filter(|e| near(e.tile(), base, 11)).copied().collect();
            (self.fight(turn, group, &close, 10), toward(base, alarm, 4), false)
        } else if !raiders.is_empty() || alarm.is_some() {
            let first = raiders
                .iter()
                .min_by_key(|e| (!e.is_military(), distance_squared(e.tile(), base), e.id()))
                .map(Unit::tile)
                .or(alarm)
                .unwrap_or(base);
            // As many as we are: nobody runs at them one by one. The guard takes the slope just
            // before them, shoots from there and lets them come up.
            if danger > 0.55 * guard && danger > 6.0 {
                let engaged = self.fight(turn, group, raiders, 9);
                let before = toward(first, base, 7.min(gap(first, base) as i32));
                (engaged, self.post(turn, base, before, first), true)
            } else {
                (self.fight(turn, group, raiders, 18), first, true)
            }
        } else {
            let to = self.goal(base).unwrap_or_else(|| {
                let (w, h) = world.map_size();
                TileCoord::new(w / 2, h / 2)
            });
            (BTreeSet::new(), self.post(turn, base, toward(base, to, 9), to), true)
        };
        let free: Vec<Unit> =
            group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
        if free.is_empty() {
            return;
        }
        let mut at = self.standable(world, at);
        if world.land_known(base) && !world.land_reachable(base, at) {
            at = self.standable(world, base);
        }
        self.march(turn, &free, at, 7, fight);
    }

    /// While no enemy building is known, up to twelve soldiers go to unseen corners, each alone.
    /// Two always do once the army is big. Returns what the view should show.
    fn seek(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        soldiers: &[Unit],
        enemies: &[Unit],
    ) -> Option<TileCoord> {
        let blind = !self.known.iter().any(|(id, k)| !harmless(k.kind) && !self.bad_target(*id));
        let big = (0..HOSTS).max_by_key(|i| self.war.hosts[*i].front.len()).unwrap_or(0);
        let front = self.war.hosts[big].front.len();
        self.war.seekers.retain(|id, _| soldiers.iter().any(|u| u.id() == *id));
        let wanted = if blind && front >= 24 {
            (front / 10).clamp(6, 12)
        } else if blind && soldiers.len() >= 16 && turn.world.seconds() > 1500 {
            // Nobody found yet: a few go and look, the rest stays together at home.
            3
        } else if front >= 40 {
            2
        } else {
            0
        };
        while self.war.seekers.len() > wanted {
            // Back to the army, which needs everybody now.
            let Some((id, _)) = self.war.seekers.pop_last() else { break };
            if front > 0 {
                self.war.hosts[big].front.insert(id);
            }
        }
        if wanted == 0 {
            self.war.trail = None;
            return None;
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
        if self.war.seekers.len() < wanted {
            // Riders are the fastest eyes.
            let mut eyes: Vec<(bool, EntityId, TileCoord)> = Vec::new();
            for u in soldiers {
                let p = self.profile(u.kind());
                if !p.siege
                    && !self.war.seekers.contains_key(&u.id())
                    && (front == 0 || self.war.hosts[big].front.contains(&u.id()))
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
        if blind && self.war.shores.len() > 4 {
            let (edge, tile) = self.war.shores[0];
            if self.timers.get("bridge").is_none_or(|t| *t <= turn.now) {
                self.war.shores.remove(0);
                self.bridge(turn, edge, tile);
            }
        }
        // Three of four glances go to the seekers while nobody is known, else one of six.
        let glance = turn.world.seconds() as usize / 3;
        let show = if blind { glance % 4 != 3 } else { glance % 6 == 1 };
        if show && !seen.is_empty() { Some(seen[glance / 2 % seen.len()]) } else { None }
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
    fn next_victim(&self, from: TileCoord, base: TileCoord, others: &[u64]) -> Option<u64> {
        let mut burden: BTreeMap<u64, f64> = BTreeMap::new();
        for k in self.known.values().filter(|k| k.kind == B::Castle) {
            *burden.entry(k.owner).or_default() += 25.0;
        }
        for f in self.pack.foes.values() {
            *burden.entry(f.owner).or_default() += f.worth * 0.35;
        }
        self.known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_target(**id))
            .map(|(_, k)| {
                let mut score = gap(k.center(), from) + 0.3 * gap(k.center(), base);
                score += burden.get(&k.owner).copied().unwrap_or(0.0).min(90.0);
                if self.war.fears(k.owner) {
                    score += 250.0;
                }
                // Each host its own realm, as long as there is another one.
                if others.contains(&k.owner) {
                    score += 500.0;
                }
                if !trains(k.kind) {
                    score += 150.0;
                }
                (score, k.owner)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, owner)| owner)
    }

    /// Whoever of this realm was seen lately: Villagers for four minutes, soldiers for two.
    fn remnant(&self, now: u64, hz: u64, owner: u64, from: TileCoord) -> Option<TileCoord> {
        let people = self
            .pack
            .prey
            .values()
            .filter(|p| p.2 == owner && now < p.1 + 240 * hz)
            .map(|p| p.0);
        let arms = self
            .pack
            .foes
            .values()
            .filter(|f| f.owner == owner && now < f.at + 120 * hz && !near(f.tile, from, 5))
            .map(|f| f.tile);
        people
            .chain(arms)
            .filter(|t| near(*t, from, 110))
            .min_by_key(|t| (distance_squared(*t, from), *t))
    }

    /// The realm under attack stays the same until nobody of it is left that we know of.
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
            // Houses and camps: his last people are near them, but not for ever.
            let left = self.remnant(turn.now, turn.hz, victim, from).is_some();
            let patience = if left { 240 } else { 60 };
            if (left || rest(false)) && turn.now < host.heart + patience * turn.hz {
                return;
            }
            eprintln!("{}s victim {victim} is finished as far as we know", turn.world.seconds());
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
                    B::Monastery | B::Market | B::Wonder => 6,
                    B::House => 90,
                    _ => 70,
                };
                if host.target == Some(**id) {
                    score -= 10;
                }
                (score, **id)
            })
            .map(|(id, k)| (*id, *k))
    }

    /// The slope the host should hold now, if any. Before a battle: his army is in sight and not
    /// yet upon us, and there is better ground close by. Before a town: once, for forty seconds,
    /// above it and outside its arrows, so that his army comes out to us.
    fn stand(
        &mut self,
        turn: &Turn<'_>,
        host: &mut Host,
        center: TileCoord,
        armed: &[Unit],
        odds: (f64, f64),
        town: Option<Known>,
    ) -> Option<TileCoord> {
        let (ours, theirs) = odds;
        let first = armed.iter().map(|e| gap(e.tile(), center) as i32).min();
        if let Some((at, until)) = host.stand {
            // They fled or died: on with it.
            let quiet = theirs < 0.15 * ours && turn.now + 25 * turn.hz > until;
            if turn.now < until && !quiet && !self.covered(at) {
                return Some(at);
            }
            host.stand = None;
            host.stand_next = turn.now + 30 * turn.hz;
            return None;
        }
        if turn.now < host.stand_next {
            return None;
        }
        if first.is_some_and(|f| f >= 9) && theirs > 0.35 * ours {
            host.stand_next = turn.now + 8 * turn.hz;
            if let Some(at) = self.perch(turn, center, mean(armed), 10) {
                self.ground.perches += 1;
                host.stand = Some((at, turn.now + 18 * turn.hz));
                return Some(at);
            }
            return None;
        }
        let (victim, k) = (host.victim?, town?);
        let away = gap(center, k.center());
        let known = host.drawn.is_some_and(|(v, until)| v == victim && turn.now < until);
        if known || !(20.0..42.0).contains(&away) || !trains(k.kind) {
            return None;
        }
        // Nothing to draw out: a town without an army is stormed at once.
        if self.foe_strength(Some(victim)) < 0.3 * ours {
            return None;
        }
        host.drawn = Some((victim, turn.now + 260 * turn.hz));
        let before = toward(k.center(), center, 22);
        let before = self.standable(turn.world, before);
        let at = self.perch(turn, before, k.center(), 10).unwrap_or(before);
        if self.covered(at) {
            return None;
        }
        self.ground.perches += 1;
        eprintln!("{}s host of {} stands above {:?} at {at:?}", turn.world.seconds(), host.front.len(), k.center());
        host.stand = Some((at, turn.now + 40 * turn.hz));
        Some(at)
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
        let from = host.place.unwrap_or_else(|| mean(front));
        self.keep_victim(turn, host, others, from, home);
        let aim = host
            .target
            .and_then(|id| self.known.get(&id))
            .map(Known::center)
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
        // Two hundred men cover more ground than fifty.
        let spread = (10.0 + 1.1 * (front.len() as f64).sqrt()).clamp(18.0, 30.0) as i32;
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
        // The ground counts: from above we are worth more than our price, from below less.
        let ours = self.worth(&group) * self.footing(turn, &group, &armed);
        let late_worth = self.worth(&late);
        if front.len() < 7 || (theirs > 6.0 && (ours + late_worth * 0.5) < 0.8 * theirs) {
            let refuge = self.war.bases[nearest(&self.war.bases, center)];
            eprintln!(
                "{}s retreat to {refuge:?}, {ours:.1} against {theirs:.1}, front {}",
                world.seconds(),
                front.len()
            );
            let hitter = armed.first().map(|e| e.owner()).map(|o| self.owner_index(o));
            if let Some(owner) = hitter.or(host.victim) {
                let lesson = 1.3 * theirs.max(self.foe_strength(Some(owner))).max(60.0);
                self.war.beaten.insert(owner, (lesson, turn.now + 480 * turn.hz));
                self.war.feared.insert(owner, turn.now + 400 * turn.hz);
            }
            if let Some(victim) = host.victim.take() {
                self.war.feared.insert(victim, turn.now + 400 * turn.hz);
            }
            host.front.clear();
            for u in front {
                self.war.sent.remove(&u.id());
            }
            self.war.retreat_until = turn.now + 20 * turn.hz;
            let post = self.standable(world, toward(refuge, center, 7));
            self.march(turn, front, post, 5, false);
            return center;
        }

        // Standing for minutes on one spot, whatever the reason, is no war: another realm then.
        match host.halt {
            Some((tile, since)) if near(tile, center, 8) && host.mood != "siege" => {
                if turn.now > since + 140 * turn.hz {
                    eprintln!("{}s host stands still at {center:?}: {}", world.seconds(), host.mood);
                    if let Some(victim) = host.victim.take() {
                        self.war.feared.insert(victim, turn.now + 600 * turn.hz);
                    }
                    host.target = None;
                    host.halt = None;
                    // Walls and Houses may bar the way: tear down whatever is near for a while.
                    host.storm = turn.now + 100 * turn.hz;
                    self.keep_victim(turn, host, others, center, home);
                }
            }
            _ => host.halt = Some((center, turn.now)),
        }
        // Who does not catch up in time comes with the next wave; the vanguard walks on.
        let mut straggling = late.len() * 3 > front.len();
        if straggling {
            let since = *host.waiting.get_or_insert(turn.now);
            if turn.now > since + 45 * turn.hz && group.len() >= 24 {
                straggling = false;
            }
        } else {
            host.waiting = None;
        }

        let mut rams: Vec<Unit> = Vec::new();
        let mut blades = 0;
        for u in &group {
            let p = self.profile(u.kind());
            if p.siege {
                rams.push(*u);
            }
            blades += usize::from(blade(&p));
        }
        // Twenty swords hack a Town Center down in a minute; a few bows only die under it.
        let breakers = blades + 8 * rams.len();
        let strong = blades >= 20 || group.len() >= 40 || (rams.len() >= 2 && group.len() >= 14);

        let mut target = self.choose(host, center, strong);
        // Hold the slope first: whoever comes near is fought from it, nobody runs down to him.
        let hold = self.stand(turn, host, center, &armed, (ours, theirs), target.map(|(_, k)| k));
        if let Some(at) = hold {
            host.mood = "holding";
            host.halt = Some((center, turn.now));
            let engaged = self.fight(turn, &group, &close, 9);
            let free: Vec<Unit> =
                front.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            self.march(turn, &free, at, 5, true);
            return center;
        }
        let engaged = self.fight(turn, &group, &close, 12);
        let mut free: Vec<Unit> =
            group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();

        if let Some((id, k)) = target
            && stuck(host, turn.now, turn.hz, id, gap(center, k.center()) as i64, !engaged.is_empty())
        {
            eprintln!("{}s stalled on {:?} at {:?}", world.seconds(), k.kind, k.center());
            self.bad_targets.insert(id, turn.now + 240 * turn.hz);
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

        // The stragglers walk to the group.
        if !late.is_empty() {
            let meet = self.standable(world, center);
            self.march(turn, &late, meet, 6, true);
        }

        // Villagers who fled are the realm of tomorrow: a party always hunts them, and everybody
        // does once nothing is left that trains.
        let heart = target.is_some_and(|(_, k)| trains(k.kind));
        let around = self
            .pack
            .prey
            .values()
            .map(|p| p.0)
            .filter(|t| near(*t, center, 55))
            .min_by_key(|t| (distance_squared(*t, center), *t));
        let last = if heart {
            None
        } else {
            host.victim.and_then(|v| self.remnant(turn.now, turn.hz, v, center))
        };
        if let Some(tile) = last.or(around) {
            let to = self.standable(world, tile);
            let to = self.reach(turn, center, to, tile);
            if !heart {
                host.mood = "hunting";
                self.march(turn, &free, to, 3, true);
                return center;
            }
            // Bows are of little use against stone: a dozen of them goes after the workers.
            if group.len() >= 40 && theirs < ours * 0.4 {
                let mut party = Vec::new();
                for u in &free {
                    let p = self.profile(u.kind());
                    if party.len() < 12 && !p.siege && p.ranged {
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
        let post = self.standable(world, toward(k.center(), center, 6));
        let open = !world.land_known(center) || world.land_reachable(center, post);
        if !open {
            self.bridge(turn, center, k.center());
        }
        let shown = world.building(id).is_some_and(|b| b.visible);
        if shown && near(k.center(), center, spread) {
            host.mood = "siege";
            let mut hands = Vec::new();
            // Arrows hardly scratch a wall: while swords and rams break it the bows stand on the
            // best ground behind them, out of its reach, and shoot whoever comes out.
            let mut behind: Vec<Unit> = Vec::new();
            if breakers >= 14 && fort(k.kind) {
                for u in &free {
                    if self.profile(u.kind()).ranged {
                        behind.push(*u);
                    }
                }
                free.retain(|u| !behind.iter().any(|b| b.id() == u.id()));
                let post = toward(k.center(), center, super::volley::arrows(k.kind) + 1);
                let post = self.standable(world, post);
                let post = self.perch(turn, post, k.center(), 5).unwrap_or(post);
                self.march(turn, &behind, post, 4, true);
            }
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
        let leg = if straggling {
            center
        } else if gap(center, k.center()) > 34.0 {
            let held = host.leg.filter(|(goal, leg, until)| {
                near(*goal, k.center(), 2) && turn.now < *until && !near(*leg, center, 9)
            });
            if let Some((_, leg, _)) = held {
                leg
            } else {
                let ahead = if rams.is_empty() { center } else { mean(&rams) };
                // A straight line can end in a cul-de-sac: the route knows the way round.
                let leg = self
                    .waypoint(turn, center, post, 28)
                    .unwrap_or_else(|| toward(ahead, k.center(), 24));
                host.leg = Some((k.center(), leg, turn.now + 9 * turn.hz));
                leg
            }
        } else {
            let side = k.area.width().max(k.area.height()) / 2 + 3;
            toward(k.center(), center, side)
        };
        let leg = self.standable(world, leg);
        let leg = self.reach(turn, center, leg, k.center());
        // Near the enemy the swords walk in front and the bows six tiles behind them.
        let (bows, front): (Vec<Unit>, Vec<Unit>) = if gap(center, k.center()) < 60.0 && blades >= 8
        {
            free.iter().partition(|u| self.profile(u.kind()).ranged)
        } else {
            (Vec::new(), free)
        };
        self.march(turn, &front, leg, 3, true);
        if !bows.is_empty() {
            let rear = self.standable(world, toward(leg, center, 6));
            let rear = self.reach(turn, center, rear, k.center());
            self.march(turn, &bows, rear, 3, true);
        }
        center
    }

    /// The tile `steps` along the known walk from `from` to `to`.
    pub fn waypoint(
        &self,
        turn: &Turn<'_>,
        from: TileCoord,
        to: TileCoord,
        steps: i32,
    ) -> Option<TileCoord> {
        let world = turn.world;
        if !world.land_known(from) || !world.land_reachable(from, to) {
            return None;
        }
        let route = world.land_route(from, to)?;
        route.iter().find(|t| !near(**t, from, steps)).copied().or(Some(to))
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
    fn strike(&mut self, turn: &mut Turn<'_>, units: Vec<EntityId>, target: EntityId, raze: bool) {
        for part in units.chunks(CHUNK) {
            let order = Order::AttackSelection { units: part.to_vec(), target };
            let ask = if raze { Ask::Raze(target) } else { Ask::Foe(target) };
            self.send(turn, order, ask);
        }
    }

    /// Gives every soldier the best unit to strike at: by its kind, and rather one below him than
    /// one above him. Returns who has a target.
    pub fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        // For each enemy: worth to a sword, to a spear, to a bow; and how high he stands.
        let mut targets: Vec<(Unit, [f64; 3], f64)> = Vec::new();
        for e in enemies {
            if targets.len() >= 70 {
                break;
            }
            if self.bad_target(e.id()) {
                continue;
            }
            let p = self.profile(e.kind());
            let hurt = -2.0 * f64::from(1.0 - e.health());
            let worth = if !e.is_military() {
                if e.kind() == UnitKind::Villager { [-2.5, -2.5, -2.0] } else { [4.0; 3] }
            } else if p.siege {
                [-6.0, -4.0, -1.0]
            } else if p.rider {
                [-3.0, -9.0, -6.0]
            } else if p.ranged {
                [-5.0, -4.0, -4.0]
            } else if p.line == UnitKind::Spearman {
                [-7.0, -4.0, -5.0]
            } else {
                [-5.0, -4.0, -6.0]
            };
            let high = self.ground.height(turn, e.tile());
            targets.push((*e, worth.map(|w| w + hurt), high));
        }
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load = vec![0_u32; targets.len()];
        for u in group {
            let p = self.profile(u.kind());
            if p.siege {
                continue;
            }
            // He steps back between two arrows and gets his next target when he turns.
            if self.bows.evading.contains_key(&u.id()) {
                engaged.insert(u.id());
                continue;
            }
            let arm = if p.ranged { 2 } else { usize::from(p.line == UnitKind::Spearman) };
            let mut stand = None;
            let mut best: Option<(f64, EntityId, usize)> = None;
            for (at, (e, worth, high)) in targets.iter().enumerate() {
                if !near(e.tile(), u.tile(), reach) {
                    continue;
                }
                let here = *stand.get_or_insert_with(|| self.ground.height(turn, u.tile()));
                let mut s = gap(e.tile(), u.tile()) + worth[arm] - 1.2 * (here - high).clamp(-1.0, 1.0);
                if u.state.attack_target == Some(e.id()) {
                    s -= 2.5;
                }
                let crowd = load[at];
                let full = if p.ranged { crowd * 4 > u32::from(e.state.hp) } else { crowd >= 4 };
                if full {
                    s += 4.5;
                }
                if best.is_none_or(|(b, id, _)| s < b || (s == b && e.id() < id)) {
                    best = Some((s, e.id(), at));
                }
            }
            let Some((_, best, at)) = best else { continue };
            engaged.insert(u.id());
            load[at] += 1;
            if u.state.attack_target != Some(best) {
                self.war.sent.remove(&u.id());
                volleys.entry(best).or_default().push(u.id());
            }
        }
        // The largest volleys first: all hosts share the orders of one decision.
        let mut volleys: Vec<_> = volleys.into_iter().collect();
        volleys.sort_by_key(|(id, units)| (std::cmp::Reverse(units.len()), *id));
        for (target, units) in volleys.into_iter().take(12) {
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
    pub fn march(
        &mut self,
        turn: &mut Turn<'_>,
        units: &[Unit],
        to: TileCoord,
        slack: i32,
        fight: bool,
    ) {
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
    pub fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if !self.due("bridge", turn.now, 14 * turn.hz) {
            return;
        }
        let world = turn.world;
        let mut hands: Vec<Unit> = world.my_units(Some(UnitKind::Villager));
        hands.retain(|v| !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding));
        let open = world.my_buildings(Some(B::Bridge)).into_iter().find(|b| !b.complete());
        if let Some(span) = open
            && self.due("span", turn.now, 90 * turn.hz)
        {
            hands.sort_by_key(|v| (distance_squared(v.tile(), span.center()), v.id()));
            let builders: Vec<EntityId> = hands.iter().take(6).map(Unit::id).collect();
            if !builders.is_empty() {
                let order = Order::Construct { builders, building: span.id() };
                self.send(turn, order, Ask::Other("span"));
            }
            return;
        }
        let bank = world.land_frontier(at, goal).unwrap_or(at);
        // One bank and one goal always give the same span: after a refusal the other direction
        // and the other bank have their turn.
        let mut spans = Vec::new();
        for start in [bank, at] {
            let aims =
                [goal, TileCoord::new(goal.x, start.y), TileCoord::new(start.x, goal.y)];
            spans.extend(aims.into_iter().filter_map(|aim| world.find_bridge_site(start, aim)));
        }
        let Some((from, to)) = spans
            .into_iter()
            .find(|(from, _)| !self.bad_sites.iter().any(|(t, _)| t == from))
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
        // Those who cannot scout by themselves ride one ring round home for the sheep.
        if world.seconds() < 150 {
            let leg = world.seconds() as f64 / 14.0;
            let ring = TileCoord::new(
                home.x + (leg.cos() * 17.0) as i32,
                home.y + (leg.sin() * 17.0) as i32,
            );
            let to = self.standable(world, ring);
            if !world.land_known(at) || world.land_reachable(at, to) {
                self.war.scout_goal = Some((to, turn.now + 12 * turn.hz));
                self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
                return;
            }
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

    /// The view window covers 128 tiles: the hosts and the band in turn, home often, the other
    /// bases now and then, the rider when nothing else is on.
    fn look(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        seeker: Option<TileCoord>,
        wild: Option<TileCoord>,
        spy: Option<TileCoord>,
        hit: bool,
    ) {
        if !self.due("look", turn.now, 2 * turn.hz) {
            return;
        }
        self.war.looking += 1;
        let slot = self.war.looking;
        let mut fields: Vec<TileCoord> = self.war.hosts.iter().filter_map(|h| h.place).collect();
        fields.extend(wild);
        let far = &self.war.bases[1..];
        let hit = hit || (self.home_hit > 0 && turn.now < self.home_hit + 12 * turn.hz);
        let tile = if slot % 5 == 0 || (hit && slot % 2 == 0) {
            home
        } else if slot % 5 == 2 && !far.is_empty() {
            far[slot / 5 % far.len()]
        } else if let Some(at) = seeker {
            at
        } else if !fields.is_empty() {
            fields[slot % fields.len()]
        } else if hit || turn.world.seconds() <= 100 {
            home
        } else {
            spy.unwrap_or(home)
        };
        turn.orders.focus_view(Some(tile));
    }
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
