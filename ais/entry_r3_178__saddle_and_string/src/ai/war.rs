//! The war of the riders. Waves of heavy horse go at the weakest realm that can be reached. A wave
//! without rams never touches a fort: it rides down Villagers and burns what lies outside the
//! arrows, and rides away from what it cannot beat, for riders can. With rams it breaks the towns,
//! Town Centers first. The foot stays and holds the towns; riders are home from far away in time.
//! (Standing orders, legs and hosts from r3_122.)
use super::{
    Ai, FOE, GOAL, Known, NONE, Out, SITE, View, fort, gap, key, near, toward, trains,
};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, PlayerId, TileCoord, Unit, UnitKind as U,
    Visibility, World, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const HOSTS: usize = 4;

#[derive(Default)]
struct Host {
    men: BTreeSet<EntityId>,
    victim: Option<PlayerId>,
    target: Option<EntityId>,
    /// The best distance to the target so far, and since when.
    best: i64,
    since: u64,
    /// When something that keeps the victim alive was last known.
    heart: u64,
    at: Option<TileCoord>,
    /// Since when the head waits for the tail, and until when it no longer does.
    waiting: u64,
    hurry: u64,
    clash: u64,
    /// Where the present leg of the march ends, for which target, and since when.
    leg: Option<(TileCoord, EntityId, u64)>,
    mood: &'static str,
}

/// An enemy soldier seen lately.
struct Foe {
    owner: PlayerId,
    at: u64,
    worth: f64,
    rider: bool,
    spear: bool,
}

#[derive(Default)]
pub struct War {
    hosts: [Host; HOSTS],
    launches: u32,
    pub spy: Option<EntityId>,
    pub ramless: bool,
    no_auto: bool,
    feared: BTreeMap<PlayerId, u64>,
    pause: u64,
    /// Who was sent where, and when.
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    foes: BTreeMap<EntityId, Foe>,
    /// The strongest army each realm ever showed; it fades by half in ten minutes.
    power: BTreeMap<PlayerId, f64>,
    prey: BTreeMap<EntityId, (PlayerId, TileCoord, u64)>,
    /// The raid on our land: strength, place, when.
    alarm: Option<(f64, TileCoord, u64)>,
    danger: f64,
    front: Option<TileCoord>,
    swept: BTreeMap<TileCoord, u64>,
    eyes: BTreeMap<EntityId, (TileCoord, u64)>,
    shores: Vec<(TileCoord, TileCoord)>,
    looks: usize,
}

impl War {
    pub fn danger(&self) -> f64 {
        self.danger
    }
    pub fn riders(&self) -> usize {
        self.foes.values().filter(|f| f.rider).count()
    }
    pub fn spears(&self) -> usize {
        self.foes.values().filter(|f| f.spear).count()
    }
    pub fn victims(&self) -> Vec<PlayerId> {
        self.hosts.iter().filter_map(|h| h.victim).collect()
    }
    /// We made peace with him.
    pub fn forgive(&mut self, owner: PlayerId) {
        self.foes.retain(|_, f| f.owner != owner);
        self.prey.retain(|_, p| p.0 != owner);
        self.power.remove(&owner);
        for h in &mut self.hosts {
            if h.victim == Some(owner) {
                h.victim = None;
                h.target = None;
            }
        }
    }
    /// Where the biggest host stands.
    pub fn spearhead(&self) -> Option<TileCoord> {
        self.hosts.iter().filter(|h| h.men.len() >= 20).max_by_key(|h| h.men.len())?.at
    }
    /// Where the men of a town gather: before it, on the enemy's side.
    pub fn post(&self, base: TileCoord) -> TileCoord {
        self.front.map_or(base, |f| toward(base, f, 9))
    }
    pub fn dead(&mut self, id: EntityId) {
        self.foes.remove(&id);
        self.prey.remove(&id);
        self.sent.remove(&id);
        self.eyes.remove(&id);
    }
    pub fn name_scout(&mut self, w: &World, units: &[Unit], now: u64) {
        if now < 60 && self.spy.is_none() {
            let kind = w.civilisation().map_or(U::Scout, |c| c.starting_scout());
            self.spy = units.iter().find(|u| u.kind() == kind).map(Unit::id);
        }
    }
    pub fn describe(&self) -> String {
        let hosts: Vec<String> = self
            .hosts
            .iter()
            .filter(|h| !h.men.is_empty())
            .map(|h| format!("{} men {} at {:?} on {:?}", h.men.len(), h.mood, h.at, h.victim))
            .collect();
        format!(
            "launches {} [{}] eyes {} powers {:.0?}",
            self.launches,
            hosts.join("; "),
            self.eyes.len(),
            self.power
        )
    }
    fn seen(&self) -> BTreeMap<PlayerId, f64> {
        let mut sums: BTreeMap<PlayerId, f64> = BTreeMap::new();
        for f in self.foes.values() {
            *sums.entry(f.owner).or_default() += f.worth;
        }
        sums
    }
    fn strength(&self, owner: PlayerId) -> f64 {
        self.power.get(&owner).copied().unwrap_or(12.0)
    }
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

fn mean<'a>(units: impl IntoIterator<Item = &'a Unit>) -> Option<TileCoord> {
    let (mut x, mut y, mut n) = (0_i64, 0_i64, 0_i64);
    for u in units {
        x += i64::from(u.tile().x);
        y += i64::from(u.tile().y);
        n += 1;
    }
    (n > 0).then(|| TileCoord::new((x / n) as i32, (y / n) as i32))
}

impl Ai {
    pub fn run_war(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let now = v.now;
        // --- Who was seen: soldiers to reckon with, Villagers to hunt.
        for e in &v.foes {
            if e.kind() == U::Villager {
                self.war.prey.insert(e.id(), (e.owner(), e.tile(), now));
            } else if self.armed(v, e) {
                let t = self.of(e.kind());
                let foe = Foe {
                    owner: e.owner(),
                    at: now,
                    worth: t.worth,
                    rider: t.rider,
                    spear: t.spear,
                };
                self.war.foes.insert(e.id(), foe);
            }
        }
        self.war.foes.retain(|_, f| now < f.at + if f.rider || f.spear { 400 } else { 240 });
        self.war.prey.retain(|_, p| {
            now < p.2 + 200 && (now < p.2 + 3 || !v.men.iter().any(|m| near(m.tile(), p.1, 4)))
        });
        self.war.feared.retain(|_, until| *until > now);
        if self.due("powers", now, 10) {
            for p in self.war.power.values_mut() {
                *p *= 0.988;
            }
            for (owner, sum) in self.war.seen() {
                let p = self.war.power.entry(owner).or_insert(0.0);
                *p = p.max(sum);
            }
        }
        if self.due("front", now, 30) {
            self.war.front = self
                .known
                .values()
                .filter(|k| !harmless(k.kind))
                .map(Known::at)
                .min_by_key(|k| (distance_squared(*k, v.home), *k));
        }

        // --- Who belongs to which host.
        let alive: BTreeMap<EntityId, &Unit> = v.men.iter().map(|u| (u.id(), u)).collect();
        let spy = self.war.spy;
        self.war.sent.retain(|id, _| alive.contains_key(id) || Some(*id) == spy);
        self.war.eyes.retain(|id, _| alive.contains_key(id));
        let mut away: BTreeSet<EntityId> = self.war.eyes.keys().copied().collect();
        for h in &mut self.war.hosts {
            h.men.retain(|id| alive.contains_key(id));
            away.extend(h.men.iter().copied());
        }
        let mut guard: Vec<&Unit> = v.men.iter().filter(|u| !away.contains(&u.id())).collect();

        // --- The raid on our land.
        let forts: Vec<TileCoord> =
            self.known.values().filter(|k| fort(k.kind)).map(Known::at).collect();
        let holdings: Vec<TileCoord> = v
            .b
            .iter()
            .map(|b| b.center())
            .filter(|c| !near(*c, v.home, 18) && !forts.iter().any(|f| near(*f, *c, 13)))
            .collect();
        let raiders: Vec<&Unit> = v
            .foes
            .iter()
            .filter(|e| self.armed(v, e))
            .filter(|e| {
                near(e.tile(), v.home, 28) || holdings.iter().any(|t| near(e.tile(), *t, 11))
            })
            .take(150)
            .collect();
        if let Some(at) = mean(raiders.iter().copied()) {
            // The mean of two raids is nobody's place: the raider nearest to it.
            let at = raiders
                .iter()
                .min_by_key(|e| (distance_squared(e.tile(), at), e.id()))
                .map_or(at, |e| e.tile());
            self.war.alarm = Some((self.worth(raiders.iter().copied()), at, now));
        }
        let alarm = self.war.alarm.filter(|a| now < a.2 + 14);
        self.war.danger = alarm.map_or(0.0, |a| a.0);
        let danger = self.war.danger;
        let base = |at: TileCoord| {
            v.towns
                .iter()
                .copied()
                .min_by_key(|t| (distance_squared(*t, at), *t))
                .unwrap_or(v.home)
        };
        // Who sits under a roof fights too.
        let hidden: f64 = v
            .b
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind != U::Villager && g.kind != U::Steward)
            .map(|g| self.of(g.kind).worth)
            .sum();
        let mut ours = self.worth(guard.iter().copied()) + hidden;
        if let Some((_, raid, _)) = alarm
            && danger > 4.0
            && ours < danger * 1.2 + 3.0
            && self.due("relief", now, 8)
        {
            // Only the strength that is missing comes back, from the nearest host; riders are
            // worth calling from twice as far as foot.
            let near_host = (0..HOSTS)
                .filter_map(|i| self.war.hosts[i].at.map(|at| (distance_squared(at, raid), i)))
                .min();
            if let Some((far, i)) = near_host
                && (far < 180 * 180 || danger > 14.0)
            {
                let mut men: Vec<&Unit> =
                    self.war.hosts[i].men.iter().filter_map(|id| alive.get(id).copied()).collect();
                men.sort_by_key(|u| {
                    (!self.of(u.kind()).rider, distance_squared(u.tile(), raid), u.id())
                });
                for u in men {
                    if ours > danger * 1.5 + 3.0 {
                        break;
                    }
                    if self.of(u.kind()).siege {
                        continue;
                    }
                    ours += self.of(u.kind()).worth;
                    self.war.hosts[i].men.remove(&u.id());
                    self.war.sent.remove(&u.id());
                    guard.push(u);
                }
            }
        }
        // Whoever is still on his way home does not fight yet. Counted as present he sent the few
        // at home out alone (r3_122).
        let present = alarm.map_or(ours, |(_, raid, _)| {
            let yard = base(raid);
            let here = guard.iter().filter(|u| near(u.tile(), raid, 30) || near(u.tile(), yard, 30));
            self.worth(here.copied()) + hidden
        });
        self.defend(v, o, &guard, alarm.map(|a| a.1), present, danger, base(v.home));

        // --- Launch, reinforce, split.
        let quiet = danger < 3.0 || danger * 5.0 < ours;
        if quiet && now >= self.war.pause && v.castle() && self.due("muster", now, 2) {
            self.muster(v, &guard, &alive);
        }

        // --- The hosts. A great army is led in turns.
        for i in 0..HOSTS {
            if self.war.hosts[i].men.is_empty() {
                self.war.hosts[i].at = None;
                self.war.hosts[i].victim = None;
                continue;
            }
            if v.men.len() >= 200 && now as usize % 2 != i % 2 {
                continue;
            }
            let mut host = std::mem::take(&mut self.war.hosts[i]);
            let men: Vec<&Unit> = host.men.iter().filter_map(|id| alive.get(id).copied()).collect();
            let others: Vec<PlayerId> = self.war.victims();
            self.campaign(v, o, &mut host, &men, &others);
            self.war.hosts[i] = host;
        }
        self.scout(v, o, &alive);
        self.look(v, o, danger > 0.0);
    }

    /// The guard: against fewer it goes out on one attack-move, against more it stands under the
    /// roof of the Town Center and shoots from there. In peace the rally points do everything.
    #[allow(clippy::too_many_arguments)]
    fn defend(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        guard: &[&Unit],
        raid: Option<TileCoord>,
        ours: f64,
        danger: f64,
        home: TileCoord,
    ) {
        let Some(raid) = raid else {
            // Out from under the roofs.
            for b in v.b.iter().filter(|b| b.complete() && fort(b.kind())) {
                for g in b.garrison() {
                    if g.kind != U::Villager && g.kind != U::Steward {
                        let order = Order::Ungarrison { building: b.id(), unit: Some(g.id) };
                        self.send(o, order, "come out", NONE, 0);
                    }
                }
            }
            let strays: Vec<&Unit> = guard
                .iter()
                .filter(|u| !v.towns.iter().any(|t| near(u.tile(), *t, 26)))
                .copied()
                .collect();
            if !strays.is_empty() {
                let to = self.standable(v, self.war.post(home));
                self.march(o, v.now, &strays, to, 12, false);
            }
            return;
        };
        let base = v
            .towns
            .iter()
            .min_by_key(|t| (distance_squared(**t, raid), **t))
            .copied()
            .unwrap_or(home);
        // A man who already strikes somebody needs no order.
        let free: Vec<&Unit> = guard
            .iter()
            .filter(|u| u.state.attack_target.is_none() && !self.of(u.kind()).siege)
            .copied()
            .collect();
        let together = guard.iter().filter(|u| near(u.tile(), raid, 20)).count() * 2 >= guard.len();
        if ours >= danger * 0.85 || near(raid, base, 12) && ours >= danger * 0.6 {
            // Whoever runs first into a real raid dies alone: they draw up out of reach first,
            // unless Villagers are dying.
            let gather =
                danger > 8.0 && !together && self.losses.len() < 3 && !near(raid, base, 16);
            let at = if gather { toward(raid, base, 15) } else { raid };
            let to = self.standable(v, at);
            self.march(o, v.now, &free, to, if gather { 6 } else { 3 }, !gather);
            return;
        }
        let post = self.standable(v, toward(base, raid, 4));
        self.march(o, v.now, &free, post, 6, true);
        if !self.due("man roofs", v.now, 4) {
            return;
        }
        for b in
            v.b.iter().filter(|b| b.complete() && fort(b.kind()) && near(b.center(), raid, 16))
        {
            // Half of the places stay free for Villagers.
            let room = (usize::from(b.garrison_capacity()) / 2).saturating_sub(b.garrison().len());
            let mut men: Vec<(i64, EntityId)> = free
                .iter()
                .filter(|u| !self.of(u.kind()).rider && near(u.tile(), b.center(), 14))
                .map(|u| (distance_squared(u.tile(), b.center()), u.id()))
                .collect();
            men.sort_unstable();
            let units: Vec<EntityId> = men.iter().take(room).map(|m| m.1).collect();
            if !units.is_empty() {
                let order = Order::GarrisonSelection { units, building: b.id() };
                self.send(o, order, "man the roof", NONE, 0);
            }
        }
    }

    /// Decides who leaves home: the healthy riders and the rams. The foot and the wounded stay.
    fn muster(&mut self, v: &View<'_>, guard: &[&Unit], alive: &BTreeMap<EntityId, &Unit>) {
        let mut present: Vec<&Unit> = guard
            .iter()
            .filter(|u| v.towns.iter().any(|t| near(u.tile(), *t, 45)))
            .copied()
            .collect();
        present.sort_by_key(|u| {
            let t = self.of(u.kind());
            (t.siege, t.rider, u.health() > 0.55, t.heavy, u.id())
        });
        let force = self.worth(present.iter().copied());
        let rams = present.iter().filter(|u| self.of(u.kind()).siege).count();
        let riders = present.iter().filter(|u| self.of(u.kind()).rider).count();
        let marching: Vec<usize> =
            (0..HOSTS).filter(|i| !self.war.hosts[*i].men.is_empty()).collect();
        let taken = self.war.victims();
        let free = (0..HOSTS).find(|i| self.war.hosts[*i].men.is_empty());
        let total = v.men.len();
        if marching.is_empty() {
            let need = 38.0 + 14.0 * f64::from(self.war.launches.min(8));
            // Riders alone raid; foot without rams only feeds the arrows of the first fort.
            let ready = rams >= 2 || riders >= 10 || self.war.ramless || force > need * 2.0;
            if force > need && ready {
                let victim = self.next_victim(v, v.home, &[]);
                let foe = victim.map_or(0.0, |p| self.war.strength(p));
                if force > 1.25 * foe {
                    let stay = (present.len() / 4).clamp(3, 50);
                    self.launch(v, 0, &present[stay.min(present.len())..], victim);
                }
            }
            return;
        }
        // A second war as soon as the first one is well manned.
        if let Some(free) = free
            && marching.iter().all(|i| self.war.hosts[*i].men.len() >= 55)
            && force > 110.0
            && (rams >= 2 || riders >= 24)
            && let Some(victim) =
                self.next_victim(v, v.home, &taken).filter(|p| !taken.contains(p))
            && force > 1.25 * self.war.strength(victim)
        {
            let stay = (present.len() / 4).clamp(8, 60);
            self.launch(v, free, &present[stay..], Some(victim));
            return;
        }
        // The next wave rides out whole: it follows the host that needs it most.
        let stay = (total / 4).clamp(6, 60);
        let wave = (10 + total / 12).min(30);
        if present.len() >= stay + wave
            && let Some(i) = marching.iter().copied().min_by_key(|i| self.war.hosts[*i].men.len())
        {
            eprintln!("{}s a wave of {} follows host {i}", v.now, present.len() - stay);
            self.war.hosts[i].men.extend(present[stay..].iter().map(|u| u.id()));
            return;
        }
        // One host of two hundred takes one town at a time while the last realms build new ones.
        if let Some(free) = free
            && let Some(big) =
                marching.iter().copied().find(|i| self.war.hosts[*i].men.len() >= 140)
            && let Some(at) = self.war.hosts[big].at
            && let Some(victim) = self.next_victim(v, at, &taken).filter(|p| !taken.contains(p))
        {
            let men: Vec<&Unit> =
                self.war.hosts[big].men.iter().filter_map(|id| alive.get(id).copied()).collect();
            let strongest = self.war.power.values().copied().fold(0.0, f64::max);
            if self.worth(men.iter().copied()) * 0.45 > strongest {
                // Every second man, so that both halves have rams.
                let mut half: Vec<&Unit> = men;
                half.sort_by_key(|u| (self.of(u.kind()).siege, u.id()));
                let half: Vec<&Unit> = half.into_iter().step_by(2).collect();
                for u in &half {
                    self.war.hosts[big].men.remove(&u.id());
                }
                self.launch(v, free, &half, Some(victim));
            }
        }
    }

    fn launch(&mut self, v: &View<'_>, i: usize, men: &[&Unit], victim: Option<PlayerId>) {
        self.war.launches += 1;
        eprintln!("{}s host {i}: {} men at {victim:?}", v.now, men.len());
        self.war.hosts[i] = Host {
            men: men.iter().map(|u| u.id()).collect(),
            victim,
            heart: v.now,
            since: v.now,
            best: i64::MAX,
            mood: "leaving",
            ..Host::default()
        };
    }

    /// The weakest realm that can be reached: his army counts for more than the way to him, for
    /// riders ride a hundred tiles in the time in which foot walks sixty.
    fn next_victim(&self, v: &View<'_>, from: TileCoord, taken: &[PlayerId]) -> Option<PlayerId> {
        let mut heads: BTreeMap<PlayerId, (f64, TileCoord, u32)> = BTreeMap::new();
        for (id, k) in &self.known {
            if trains(k.kind) && !self.banned(FOE, u64::from(id.0)) {
                let score = gap(k.at(), from) + 0.4 * gap(k.at(), v.home);
                let entry = heads.entry(k.owner).or_insert((score, k.at(), 0));
                entry.2 += 1;
                if score < entry.0 {
                    (entry.0, entry.1) = (score, k.at());
                }
            }
        }
        heads
            .into_iter()
            .map(|(owner, (close, at, schools))| {
                let castles = self
                    .known
                    .values()
                    .filter(|k| k.owner == owner && k.kind == B::Castle)
                    .count() as f64;
                let mut score = close * 0.7
                    + castles * 16.0
                    + f64::from(schools.min(12)) * 3.0
                    + self.war.strength(owner).min(300.0) * 0.8;
                if !v.approach(at) {
                    score += 220.0;
                }
                if self.war.feared.contains_key(&owner) {
                    score += 260.0;
                }
                if taken.contains(&owner) {
                    score += 400.0;
                }
                (score, owner)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|x| x.1)
    }

    /// The victim's next building. The Town Centers fall first: whoever razes the last one
    /// inherits the realm as soon as fewer than five of its soldiers live.
    fn choose(&self, host: &Host, from: TileCoord, rams: bool, strong: bool) -> Option<EntityId> {
        let forts: Vec<TileCoord> = self
            .known
            .values()
            .filter(|k| if strong { k.kind == B::Castle && !rams } else { fort(k.kind) })
            .map(Known::at)
            .collect();
        self.known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == host.victim
                    && !harmless(k.kind)
                    && !self.banned(FOE, u64::from(id.0))
                    && !forts.iter().any(|f| near(*f, k.at(), 11))
            })
            .min_by_key(|(id, k)| {
                let extra = match k.kind {
                    B::TownCenter => -40,
                    // A raid lives on the hands that work there.
                    B::LumberCamp | B::MiningCamp | B::Mill if !strong => -12,
                    B::Castle => 20,
                    B::Dock => 25,
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -6,
                    B::Monastery | B::Market | B::Wonder => 6,
                    B::House => 90,
                    _ => 60,
                };
                let same = if host.target == Some(**id) { 12 } else { 0 };
                (gap(k.at(), from) as i64 + extra - same, **id)
            })
            .map(|(id, _)| *id)
    }

    /// Enemies as a host with this share of riders meets them: a pike is worth three men then.
    fn menace(&self, foes: &[&Unit], share: f64) -> f64 {
        foes.iter()
            .map(|e| {
                let t = self.of(e.kind());
                let edge = if t.spear { 1.0 + 1.8 * share } else { 1.0 };
                t.worth * edge * (0.3 + 0.7 * f64::from(e.health()))
            })
            .sum()
    }

    fn campaign(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        host: &mut Host,
        men: &[&Unit],
        others: &[PlayerId],
    ) {
        let now = v.now;
        let Some(middle) = mean(men.iter().copied()) else { return };
        // --- The victim stays the same until it can train nobody and its people are gone.
        let alive = host.victim.is_some_and(|p| {
            self.known.iter().any(|(id, k)| {
                k.owner == p && trains(k.kind) && !self.banned(FOE, u64::from(id.0))
            })
        });
        if alive {
            host.heart = now;
        } else {
            let people =
                host.victim.is_some_and(|p| self.war.prey.values().any(|(who, _, _)| *who == p));
            if host.victim.is_none() || now > host.heart + if people { 150 } else { 30 } {
                let next = self.next_victim(v, middle, others);
                if next != host.victim {
                    eprintln!("{}s {} men turn from {:?} to {next:?}", now, men.len(), host.victim);
                }
                host.victim = next;
                host.heart = now;
                host.target = None;
            }
        }
        // --- The head of the host: the man with company nearest to the aim, and all round him.
        let aim =
            host.target.and_then(|id| self.known.get(&id)).map(Known::at).unwrap_or(middle);
        let sample: Vec<TileCoord> =
            men.iter().step_by(men.len().div_ceil(50).max(1)).map(|u| u.tile()).collect();
        let spread = (13 + ((men.len() as f64).sqrt() * 0.8) as i32).max(18);
        let head = sample
            .iter()
            .min_by_key(|at| {
                let company = sample.iter().filter(|x| near(**x, **at, spread * 2 / 3)).count();
                (company * 3 < sample.len(), distance_squared(**at, aim), **at)
            })
            .copied()
            .unwrap_or(middle);
        let (group, late): (Vec<&Unit>, Vec<&Unit>) =
            men.iter().partition(|u| near(u.tile(), head, spread));
        let centre = mean(group.iter().copied()).unwrap_or(head);
        let at = group
            .iter()
            .min_by_key(|u| (distance_squared(u.tile(), centre), u.id()))
            .map_or(head, |u| u.tile());
        host.at = Some(at);
        let rams: Vec<&Unit> =
            group.iter().filter(|u| self.of(u.kind()).siege).copied().collect();
        let riders = men.iter().filter(|u| self.of(u.kind()).rider).count();
        let share = riders as f64 / men.len().max(1) as f64;

        // --- Is this fight worth it?
        let close: Vec<&Unit> = v
            .foes
            .iter()
            .filter(|e| e.is_military() && near(e.tile(), at, spread + 2))
            .collect();
        let arrows = self
            .known
            .values()
            .filter(|k| fort(k.kind) && near(k.at(), at, 11))
            .map(|k| if k.kind == B::WatchTower { 1.5 } else { 5.0 })
            .sum::<f64>()
            * if rams.len() >= 2 { 0.5 } else { 1.0 };
        let theirs = self.menace(&close, share) + arrows;
        // Those who are here fight now; the tail comes too late for half of its worth.
        let whole = self.worth(group.iter().copied()) + 0.5 * self.worth(late.iter().copied());
        // Foot that turns its back dies without a blow; riders leave a bad fight in time.
        let nerve = 0.72 + 0.2 * share;
        if men.len() < 6 || (theirs > 6.0 && whole < theirs * nerve) {
            eprintln!("{now}s {} men go home, {whole:.0} against {theirs:.0}", men.len());
            if let Some(p) = host.victim.take() {
                self.war.feared.insert(p, now + 300);
                let shown = self.war.power.entry(p).or_insert(0.0);
                *shown = shown.max(theirs);
            }
            self.war.pause = now + 40;
            let to = self.standable(v, self.war.post(v.home));
            for u in men {
                self.war.sent.remove(&u.id());
            }
            self.march(o, now, men, to, 8, false);
            host.men.clear();
            host.at = None;
            return;
        }
        // The tail walks after the head.
        if !late.is_empty() {
            let to = self.standable(v, at);
            self.march(o, now, &late, to, 6, true);
        }
        let hewers = group.len() - rams.len();
        let strong = rams.len() >= 2 && hewers >= 12
            || hewers >= if self.war.ramless { 30 } else { 70 };

        // --- An enemy army comes first: whoever only chops at a house turns round.
        let clash: Vec<&Unit> = close
            .iter()
            .filter(|e| strong || !self.covered(e.tile(), 9))
            .copied()
            .collect();
        if clash.len() >= 3 && now >= host.clash + 5 {
            host.clash = now;
            let ids: BTreeSet<EntityId> = clash.iter().map(|e| e.id()).collect();
            let free: Vec<EntityId> = group
                .iter()
                .filter(|u| {
                    !self.of(u.kind()).siege
                        && u.state.attack_target.is_none_or(|t| !ids.contains(&t))
                        && clash.iter().any(|e| near(e.tile(), u.tile(), 16))
                })
                .map(|u| u.id())
                .collect();
            if !free.is_empty()
                && let Some(to) = mean(clash.iter().copied())
            {
                let to = clash
                    .iter()
                    .min_by_key(|e| (distance_squared(e.tile(), to), e.id()))
                    .map_or(to, |e| e.tile());
                for id in &free {
                    self.war.sent.insert(*id, (to, now));
                }
                let to = self.standable(v, to);
                let order = Order::FormationMove {
                    units: free,
                    formation: Formation::Box,
                    to,
                    queued: false,
                    attack_move: true,
                };
                self.send(o, order, "clash", GOAL, key(to));
            }
        }
        let fighting = clash.len() >= 3;

        // --- Raiders ride down whoever works outside the arrows; a grown host sends its riders.
        if !fighting && share > 0.5 {
            let reach = if strong { 14 } else { 30 };
            let game = self
                .war
                .prey
                .values()
                .filter(|p| now < p.2 + 12 && near(p.1, at, reach) && !self.covered(p.1, 9))
                .map(|p| p.1)
                .min_by_key(|t| (distance_squared(*t, at), *t));
            if let Some(tile) = game {
                let hunters: Vec<&Unit> = group
                    .iter()
                    .filter(|u| self.of(u.kind()).rider && u.state.attack_target.is_none())
                    .take(if strong { 12 } else { 60 })
                    .copied()
                    .collect();
                let to = self.reach(v, o, at, tile, tile);
                self.march(o, now, &hunters, to, 2, true);
                if !strong {
                    host.mood = "riding down";
                    host.since = now;
                    return;
                }
            }
        }

        // --- The next building.
        let last = host.target;
        host.target = self.choose(host, at, rams.len() >= 2 || self.war.ramless, strong);
        let Some((id, k)) = host.target.and_then(|id| self.known.get(&id).map(|k| (id, *k))) else {
            self.hunt_down(v, o, host, &group, at);
            return;
        };
        let distance = gap(at, k.at()) as i64;
        if last != host.target || distance + 3 < host.best || fighting {
            host.best = if last == host.target { host.best.min(distance) } else { distance };
            host.since = now;
        } else if now > host.since + if distance < 9 { 200 } else { 130 } {
            // Shuffling at a river or before a wall is no progress: take another realm.
            eprintln!("{now}s stalled before {:?} at {:?}", k.kind, k.at());
            self.ban(FOE, u64::from(id.0), now + 240);
            if let Some(p) = host.victim.take() {
                self.war.feared.insert(p, now + 500);
            }
            host.target = None;
            return;
        }
        let shown = v.w.building(id).is_some_and(|b| b.visible);
        if shown && near(k.at(), at, 20) {
            host.mood = "siege";
            // Before a fort the men follow the rams: whoever comes first gets all the arrows.
            let storm = fort(k.kind) && !rams.is_empty();
            let led = !storm || rams.iter().any(|u| near(u.tile(), k.at(), 7));
            let mut hands = Vec::new();
            let mut behind = Vec::new();
            for u in &group {
                let ram = self.of(u.kind()).siege;
                if u.state.attack_target == Some(id) {
                    continue;
                }
                if ram {
                    if u.state.attack_target.is_none() || u.idle() {
                        hands.push(u.id());
                    }
                } else if !led {
                    behind.push(*u);
                } else if u.state.attack_target.is_none()
                    && !fighting
                    && self.fresh(u, k.at(), now, 6)
                {
                    hands.push(u.id());
                }
            }
            if !behind.is_empty() && !fighting {
                let post = self.standable(v, toward(k.at(), v.home, 13));
                self.march(o, now, &behind, post, 5, true);
            }
            if !hands.is_empty() {
                let order = Order::AttackSelection { units: hands, target: id };
                self.send(o, order, "raze", FOE, u64::from(id.0));
            }
            return;
        }
        if fighting {
            host.mood = "fighting";
            return;
        }
        host.mood = "marching";
        // The head waits half a minute for the tail, then goes on for two minutes.
        if late.len() * 3 > men.len() && now >= host.hurry {
            if host.waiting == 0 {
                host.waiting = now;
            }
            if now < host.waiting + 35 {
                return;
            }
            host.hurry = now + 120;
        }
        host.waiting = 0;
        // In legs, so that the riders do not leave the rams behind. A leg stands until it is
        // walked: with a new goal in every decision the ranks formed up again and again.
        let ahead = mean(rams.iter().copied()).unwrap_or(at);
        if let Some((leg, for_whom, since)) = host.leg
            && for_whom == id
            && now < since + 50
            && !near(ahead, leg, 8)
        {
            self.march(o, now, &group, leg, 5, true);
            return;
        }
        let leg = if gap(at, k.at()) > 40.0 {
            toward(ahead, k.at(), if rams.is_empty() { 36 } else { 26 })
        } else {
            toward(k.at(), at, if fort(k.kind) { 12 } else { 4 })
        };
        let leg = self.reach(v, o, at, leg, k.at());
        host.leg = Some((leg, id, now));
        self.march(o, now, &group, leg, 5, true);
    }

    /// Nothing left to raze: his people first, then whatever country nobody has seen.
    fn hunt_down(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        host: &mut Host,
        group: &[&Unit],
        at: TileCoord,
    ) {
        let game = self
            .war
            .prey
            .values()
            .filter(|p| near(p.1, at, 50) || Some(p.0) == host.victim)
            .filter(|p| !self.covered(p.1, 9))
            .map(|p| p.1)
            .min_by_key(|t| (distance_squared(*t, at), *t));
        if let Some(tile) = game {
            host.mood = "hunting";
            let to = self.reach(v, o, at, tile, tile);
            self.march(o, v.now, group, to, 3, true);
            return;
        }
        let blocked = host.victim.is_some()
            && self.known.values().any(|k| Some(k.owner) == host.victim && fort(k.kind));
        if blocked {
            // Only what lies under his arrows is left: out of their reach until the rams are here.
            host.mood = "waiting for rams";
            if self.covered(at, 12) {
                let to = self.standable(v, toward(at, v.home, 14));
                self.march(o, v.now, group, to, 4, false);
            }
            return;
        }
        host.mood = "searching";
        host.victim = None;
        if (group.iter().all(|u| u.idle()) || v.now > host.since + 60)
            && self.due("search", v.now, 6)
            && let Some(to) = self.unseen(v, at)
        {
            host.since = v.now;
            self.march(o, v.now, group, to, 3, true);
        }
    }

    /// `to` itself, or as near to the goal as the known ground allows; then a bridge.
    fn reach(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        from: TileCoord,
        to: TileCoord,
        goal: TileCoord,
    ) -> TileCoord {
        let to = self.standable(v, to);
        if !v.w.land_known(from) || v.w.land_reachable(from, to) {
            return to;
        }
        let post = self.standable(v, goal);
        if v.w.land_reachable(from, post) {
            return post;
        }
        let edge = v.w.land_frontier(from, goal);
        if self.due("war bridge", v.now, 14)
            && o.bank.wood >= 25
            && v.total(B::Bridge) == v.done(B::Bridge)
        {
            let bank = edge.unwrap_or(from);
            if let Some((p, q)) = v.w.find_bridge_site(bank, goal)
                && !self.banned(SITE, key(p))
            {
                self.lay_bridge(v, o, p, q);
            }
        }
        edge.unwrap_or(to)
    }

    fn fresh(&mut self, u: &Unit, to: TileCoord, now: u64, wait: u64) -> bool {
        if self.war.sent.get(&u.id()).is_some_and(|(g, at)| *g == to && now < at + wait) {
            return false;
        }
        self.war.sent.insert(u.id(), (to, now));
        true
    }

    /// One order for everybody who is neither there nor on his way. The slow ones and those of
    /// one neighbourhood walk together: a formation gathers round its middle first.
    fn march(
        &mut self,
        o: &mut Out<'_>,
        now: u64,
        units: &[&Unit],
        to: TileCoord,
        slack: i32,
        fight: bool,
    ) {
        let mut parties: BTreeMap<(bool, bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            // Whoever strikes at somebody walks on by himself afterwards.
            if near(u.tile(), to, slack) || (fight && u.state.attack_target.is_some()) {
                continue;
            }
            let wait = if u.idle() { 4 } else { 40 };
            let told = self.war.sent.get(&u.id());
            if told.is_some_and(|(goal, at)| near(*goal, to, 5) && now < at + wait) {
                continue;
            }
            let t = self.of(u.kind());
            let cell =
                (t.siege, t.rider, u.tile().x.div_euclid(32), u.tile().y.div_euclid(32));
            parties.entry(cell).or_default().push(u.id());
        }
        for units in parties.into_values().take(8) {
            for id in &units {
                self.war.sent.insert(*id, (to, now));
            }
            let order = Order::FormationMove {
                units,
                formation: Formation::Box,
                to,
                queued: false,
                attack_move: fight,
            };
            self.send(o, order, "march", GOAL, key(to));
        }
    }

    /// A reachable place to look at next; it is marked as looked at.
    fn unseen(&mut self, v: &View<'_>, from: TileCoord) -> Option<TileCoord> {
        let (w, h) = v.w.map_size();
        let step = (w.max(h) / 24).max(10);
        let mut spots = Vec::new();
        for y in (step / 2..h).step_by(step as usize) {
            for x in (step / 2..w).step_by(step as usize) {
                let tile = TileCoord::new(x, y);
                let seen = self.war.swept.get(&tile).copied().unwrap_or(0);
                let fog = match v.w.visibility(tile) {
                    Visibility::Unexplored => 0,
                    Visibility::Explored => 600,
                    Visibility::Visible => 4000,
                };
                let close = if near(tile, v.home, 40) { 200 } else { 0 };
                spots.push((seen + fog + close + gap(tile, from) as u64 * 4, tile));
            }
        }
        spots.sort_unstable();
        for (_, tile) in spots.into_iter().take(6) {
            self.war.swept.insert(tile, v.now + 120);
            let spot = self.standable(v, tile);
            if v.walk(from, spot) {
                return Some(spot);
            }
            if let Some(edge) = v.w.land_frontier(from, tile) {
                // Nobody can walk there: one look from the near side, then a bridge.
                self.war.swept.insert(tile, v.now + 700);
                self.war.shores.push((edge, tile));
                if !near(edge, from, 3) {
                    return Some(self.standable(v, edge));
                }
            }
        }
        None
    }

    /// The rider looks for sheep, then for enemies; later a few soldiers look for the last ones.
    fn scout(&mut self, v: &View<'_>, o: &mut Out<'_>, alive: &BTreeMap<EntityId, &Unit>) {
        let now = v.now;
        if let Some(spy) = self.war.spy.and_then(|id| v.w.unit(id)).filter(|u| u.alive()) {
            if now < 130 && !self.war.no_auto {
                if !spy.state.auto_scout && self.due("autoscout", now, 4) {
                    self.war.no_auto = !spy.state.can_auto_scout;
                    let order = Order::AutoScout { unit: spy.id(), enabled: true };
                    self.send(o, order, "autoscout", NONE, 0);
                }
            } else {
                let (goal, until) =
                    self.war.sent.get(&spy.id()).copied().unwrap_or((spy.tile(), 0));
                if (near(goal, spy.tile(), 5) || now > until || spy.idle())
                    && self.due("ride", now, 3)
                {
                    let to = if now < 130 {
                        // He who cannot scout by himself goes round the town: the sheep are there.
                        let a = (now / 4) as f64 * std::f64::consts::FRAC_PI_4;
                        let r = 13.0 + (now / 30) as f64 * 5.0;
                        let (w, h) = v.w.map_size();
                        let at = TileCoord::new(
                            (v.home.x + (a.cos() * r) as i32).clamp(2, (w - 3).max(2)),
                            (v.home.y + (a.sin() * r) as i32).clamp(2, (h - 3).max(2)),
                        );
                        Some(self.standable(v, at))
                    } else {
                        self.unseen(v, spy.tile())
                    };
                    if let Some(to) = to {
                        self.war.sent.insert(spy.id(), (to, now + 60));
                        let order = Order::Move { unit: spy.id(), to };
                        self.send(o, order, "ride", GOAL, key(to));
                    }
                }
            }
        }
        if !self.due("eyes", now, 6) {
            return;
        }
        // While no victim is known riders go to unseen corners, each alone; a grown army always
        // spares some eyes for the next one.
        let rivals: BTreeSet<PlayerId> = self
            .known
            .iter()
            .filter(|(id, k)| trains(k.kind) && !self.banned(FOE, u64::from(id.0)))
            .map(|(_, k)| k.owner)
            .collect();
        let men = v.men.len();
        let wanted = if now < 1200 || men < 6 {
            0
        } else if rivals.is_empty() {
            (men / 6).clamp(1, 14)
        } else if rivals.len() < 3 && men >= 30 {
            (men / 40).clamp(1, 4)
        } else {
            0
        };
        while self.war.eyes.len() > wanted {
            self.war.eyes.pop_last();
        }
        if self.war.eyes.len() < wanted {
            let mut pool: Vec<(bool, bool, EntityId, TileCoord)> = v
                .men
                .iter()
                .filter(|u| !self.of(u.kind()).siege && !self.war.eyes.contains_key(&u.id()))
                .map(|u| {
                    let t = self.of(u.kind());
                    (!t.rider, t.heavy, u.id(), u.tile())
                })
                .collect();
            pool.sort_unstable();
            for (_, _, id, at) in pool.into_iter().take(wanted - self.war.eyes.len()) {
                for h in &mut self.war.hosts {
                    h.men.remove(&id);
                }
                self.war.eyes.insert(id, (at, 0));
            }
        }
        let eyes: Vec<(EntityId, TileCoord, u64)> =
            self.war.eyes.iter().map(|(id, (g, t))| (*id, *g, *t)).collect();
        for (id, goal, until) in eyes {
            let Some(u) = alive.get(&id) else { continue };
            if (near(goal, u.tile(), 6) || now > until || u.idle())
                && let Some(to) = self.unseen(v, u.tile())
            {
                self.war.eyes.insert(id, (to, now + 90));
                self.send(o, Order::Move { unit: id, to }, "eye", GOAL, key(to));
            }
        }
        // Somebody stood at each of these banks by now, so the far side is explored.
        if v.age >= Age::Feudal
            && self.war.shores.len() > if rivals.is_empty() { 1 } else { 5 }
            && o.bank.wood >= 60
            && v.total(B::Bridge) == v.done(B::Bridge)
            && self.due("shore bridge", now, 20)
        {
            let (edge, tile) = self.war.shores.remove(0);
            if rivals.len() < 2
                && let Some((p, q)) = v.w.find_bridge_site(edge, tile)
                && !self.banned(SITE, key(p))
            {
                self.lay_bridge(v, o, p, q);
            }
        }
        self.war.shores.truncate(12);
    }

    /// The view covers 128 tiles: home often, the hosts in turn, the scout when nothing else is on.
    fn look(&mut self, v: &View<'_>, o: &mut Out<'_>, hit: bool) {
        if !self.due("look", v.now, 4) {
            return;
        }
        self.war.looks += 1;
        let n = self.war.looks;
        let fields: Vec<TileCoord> = self.war.hosts.iter().filter_map(|h| h.at).collect();
        let eyes: Vec<TileCoord> = self
            .war
            .eyes
            .keys()
            .filter_map(|id| v.w.unit(*id))
            .map(|u| u.tile())
            .collect();
        let tile = if n % 4 == 0 || (hit && n % 2 == 0) {
            v.towns.get(n / 4 % v.towns.len().max(1)).copied().unwrap_or(v.home)
        } else if !eyes.is_empty() && (fields.is_empty() || n % 4 == 1) {
            eyes[n / 4 % eyes.len()]
        } else if !fields.is_empty() {
            fields[n / 2 % fields.len()]
        } else if hit || v.now < 120 {
            v.home
        } else {
            self.war.spy.and_then(|id| v.w.unit(id)).map_or(v.home, |u| u.tile())
        };
        o.orders.focus_view(Some(tile));
    }
}
