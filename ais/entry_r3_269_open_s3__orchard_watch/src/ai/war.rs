//! The flood. The army camps in the town next to the enemy, so with every new town the march gets
//! shorter. When it is clearly stronger than the nearest realm and has rams, it goes for its Town
//! Centers; whoever is trained follows in companies. A raid on any town is met by those at hand
//! first, then by the nearest host. (Marches and sieges learnt from Standing Orders r3_122.)
use super::{Ai, FOE, GOAL, Known, NONE, Out, SITE, View, fort, gap, key, near, toward, trains};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, PlayerId, TileCoord, Unit, UnitKind as U,
    Visibility, World, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const HOSTS: usize = 5;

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
    /// Keep fighting through short gaps in the view of this front.
    committed_until: u64,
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
    pub(super) sent: BTreeMap<EntityId, (TileCoord, u64)>,
    foes: BTreeMap<EntityId, Foe>,
    prey: BTreeMap<EntityId, (PlayerId, TileCoord, u64)>,
    /// The raid on our land: strength, place, when.
    alarm: Option<(f64, TileCoord, u64)>,
    danger: f64,
    /// The nearest enemy building to any of our towns.
    front: Option<TileCoord>,
    swept: BTreeMap<TileCoord, u64>,
    eyes: BTreeMap<EntityId, (TileCoord, u64)>,
    shores: Vec<(TileCoord, TileCoord)>,
    looks: usize,
    next_front: usize,
    next_town: usize,
    next_eye: usize,
}

impl War {
    pub fn danger(&self) -> f64 {
        self.danger
    }
    pub fn front(&self) -> Option<TileCoord> {
        self.front
    }
    pub fn riders(&self) -> usize {
        self.foes.values().filter(|f| f.rider).count()
    }
    pub fn victims(&self) -> BTreeSet<PlayerId> {
        self.hosts.iter().filter_map(|h| h.victim).collect()
    }
    /// Peace: nobody marches at a friend.
    pub fn forgive(&mut self, friend: PlayerId) {
        for h in &mut self.hosts {
            if h.victim == Some(friend) {
                h.victim = None;
                h.target = None;
                h.committed_until = 0;
                h.leg = None;
            }
        }
        self.foes.retain(|_, f| f.owner != friend);
        self.prey.retain(|_, p| p.0 != friend);
    }
    /// The camp of the men at home: in the town next to the war, on the enemy's side. A school far
    /// behind keeps its men while the realm is small, so that they are together.
    pub fn post(&self, v: &View<'_>, from: TileCoord) -> TileCoord {
        match self.front {
            Some(f) => {
                let camp = v.hold(f);
                let base = if near(camp, from, 90) { camp } else { v.hold(from) };
                toward(base, f, 8)
            }
            None => v.hold(from),
        }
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
        format!("launches {} [{}] eyes {}", self.launches, hosts.join("; "), self.eyes.len())
    }
    fn strength(&self, owner: Option<PlayerId>) -> f64 {
        let mut sums: BTreeMap<PlayerId, f64> = BTreeMap::new();
        for f in self.foes.values() {
            *sums.entry(f.owner).or_default() += f.worth;
        }
        match owner {
            Some(owner) => sums.get(&owner).copied().unwrap_or(0.0),
            None => sums.into_values().fold(0.0, f64::max),
        }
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
                let foe = Foe { owner: e.owner(), at: now, worth: t.worth, rider: t.rider };
                self.war.foes.insert(e.id(), foe);
            }
        }
        self.war.foes.retain(|_, f| now < f.at + if f.rider { 400 } else { 240 });
        // Only forget a villager if we have actually checked the spot.
        // Visibility is indexed and does not require scanning each host.
        self.war.prey.retain(|_, p| {
            now < p.2 + 200 && (now < p.2 + 3 || v.w.visibility(p.1)!=Visibility::Visible)
        });
        self.war.feared.retain(|_, until| *until > now);
        if self.due("front", now, 20) {
            // What lies near any of our towns, measured a little from home too, so that it does
            // not jump about.
            self.war.front = self
                .known
                .values()
                .filter(|k| !harmless(k.kind))
                .map(Known::at)
                .min_by_key(|k| {
                    ((gap(*k, v.hold(*k)) + 0.3 * gap(*k, v.home)) as i64, *k)
                });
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
        let holdings: Vec<TileCoord> = if v.foes.is_empty() {Vec::new()} else { v
            .b
            .iter()
            .filter(|b| !matches!(b.kind(), B::Farm | B::House))
            .map(|b| b.center())
            .filter(|c| !near(*c, v.home, 18) && !forts.iter().any(|f| near(*f, *c, 13)))
            .collect() };
        let raiders: Vec<&Unit> = v
            .foes
            .iter()
            .filter(|e| self.armed(v, e))
            .filter(|e| {
                near(e.tile(), v.home, 27) || v.towns.iter().any(|t| near(e.tile(),*t,18))
                  || (!forts.iter().any(|f|near(*f,e.tile(),14)) && holdings.iter().any(|t| near(e.tile(), *t, 10)))
            })
            .take(150)
            .collect();
        // The town with the strongest raid counts, not the mean of two.
        let mut raids: BTreeMap<TileCoord, (f64, TileCoord, i64)> = BTreeMap::new();
        for e in &raiders {
            let town = v.hold(e.tile());
            let away = distance_squared(e.tile(), town);
            let raid = raids.entry(town).or_insert((0.0, e.tile(), away));
            let crown = self.court.capital.is_some_and(|c| near(e.tile(),c,17));
            let threat = self.of(e.kind());
            let weight = if threat.siege { 3.0 } else { threat.worth };
            raid.0 += weight * (0.3 + 0.7 * f64::from(e.health())) * if crown { 1.65 } else { 1.0 };
            if away < raid.2 {
                (raid.1, raid.2) = (e.tile(), away);
            }
        }
        if let Some((worth, at, _)) = raids.values().max_by(|a, b| a.0.total_cmp(&b.0)) {
            self.war.alarm = Some((*worth, *at, now));
        }
        let alarm = self.war.alarm.filter(|a| now < a.2 + 14);
        self.war.danger = alarm.map_or(0.0, |a| a.0);
        let danger = self.war.danger;
        let backed = alarm.map_or(0.0,|(_,raid,_)| {
            self.worth(self.watch.sentries.iter().filter_map(|id|v.w.unit(*id))
                .filter(|u|near(u.tile(),raid,24)).collect::<Vec<_>>().iter())
        });
        let mut ours = self.worth(guard.iter().copied())+backed;
        if let Some((_, raid, _)) = alarm
            && danger > 4.0
            && ours < danger * 1.2 + 3.0
            && self.due("relief", now, 8)
        {
            // Only the strength that is missing comes back, from the nearest host.
            let near_host = (0..HOSTS)
                .filter_map(|i| self.war.hosts[i].at.map(|at| (distance_squared(at, raid), i)))
                .min();
            if let Some((far, i)) = near_host
                && (far < 110 * 110 || danger > 14.0)
            {
                let mut men: Vec<&Unit> =
                    self.war.hosts[i].men.iter().filter_map(|id| alive.get(id).copied()).collect();
                men.sort_by_key(|u| (distance_squared(u.tile(), raid), u.id()));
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
        // Whoever is still on his way home does not fight yet (r3_122).
        let present = alarm.map_or(ours, |(_, raid, _)| {
            let yard = v.hold(raid);
            let here =
                guard.iter().filter(|u| near(u.tile(), raid, 30) || near(u.tile(), yard, 30));
            // The arrows of the town fight with us.
            backed + self.worth(here.copied()) + if near(yard, raid, 14) { 5.0 } else { 0.0 }
        });
        self.defend(v, o, &guard, alarm.map(|a| a.1), present, danger);

        // --- Launch, reinforce, split.
        let quiet = danger < 3.0 || danger * 5.0 < ours;
        if quiet && now >= self.war.pause && v.castle() && self.due("muster", now, 4) {
            self.muster(v, &guard, &alive);
        }

        // --- The hosts. A great army is led in turns.
        let turn = (now / 2) as usize;
        for i in 0..HOSTS {
            if self.war.hosts[i].men.is_empty() {
                self.war.hosts[i].at = None;
                self.war.hosts[i].victim = None;
                continue;
            }
            if v.men.len() >= 250 && turn % 2 != i % 2 {
                continue;
            }
            let mut host = std::mem::take(&mut self.war.hosts[i]);
            let men: Vec<&Unit> = host.men.iter().filter_map(|id| alive.get(id).copied()).collect();
            let others: Vec<PlayerId> = self.war.hosts.iter().filter_map(|h| h.victim).collect();
            self.campaign(v, o, &mut host, &men, &others);
            self.war.hosts[i] = host;
        }

        self.scout(v, o, &alive);
        self.look(v, o, danger > 0.0);
    }

    /// Small groups which arrive in the thick of a fight should fight
    /// immediately. A formation still assembling on the far side of the
    /// melee can otherwise lose half its members before striking.
    pub(super) fn melee(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if v.foes.is_empty() || v.men.is_empty() || o.sent>72 {return;}
        let mut cells = BTreeMap::<(i32,i32),Vec<&Unit>>::new();
        for e in v.foes.iter().filter(|e| self.armed(v,e) && e.alive()) {
            let at=e.tile();
            cells.entry((at.x/8,at.y/8)).or_default().push(e);
        }
        if cells.is_empty() {return;}
        let mut commands=BTreeMap::<EntityId,Vec<EntityId>>::new();
        let start = (v.now as usize / 2 * 157) % v.men.len();
        for u in v.men.iter().cycle().skip(start).take(v.men.len().min(220)) {
            if commands.len()>=17 {break;}
            let ty=self.of(u.kind());
            if ty.siege || ty.ranged || self.watch.striking.contains_key(&u.id()) {continue;}
            if let Some(t)=u.state.attack_target {
                if self.known.get(&t).is_some_and(|k| matches!(k.kind,B::TownCenter|B::Castle))
                    || v.w.unit(t).is_some_and(|e|e.is_military() && near(u.tile(),e.tile(),3)) {continue;}
            }
            let p = u.tile();
            let mut best=None;
            for x in (p.x-6).div_euclid(8)..=(p.x+6)/8 {
                for y in (p.y-6).div_euclid(8)..=(p.y+6)/8 {
                    if let Some(enemies) = cells.get(&(x,y)) {
                        for &e in enemies.iter().take(36) {
                            let d=distance_squared(p,e.tile());
                            // Autonomous attackers can switch instantly
                            // to an enemy in reach. Don't lock them onto
                            // a distant swordsman behind the front.
                            if d>9 || d>2 && u.state.attack_target.is_some() {continue;}
                            let hands=commands.get(&e.id()).map_or(0,Vec::len);
                            if hands>=6 {continue;}
                            let score = d*4 + i64::from(e.state.hp.min(100))/3 + hands as i64*4
                                - if ty.spear && self.of(e.kind()).rider {26} else {0};
                            if best.is_none_or(|b| (score,e.id())<b) { best=Some((score,e.id())); }
                        }
                    }
                }
            }
            if let Some((_,target))=best && u.state.attack_target!=Some(target) {
                commands.entry(target).or_default().push(u.id());
            }
        }
        for (target,units) in commands {
            self.send(o,Order::AttackSelection{units,target},"melee",NONE,0);
        }
    }

    /// The guard: against fewer it goes out on one attack-move, against more it stands under the
    /// arrows of the raided town. In peace it walks to the camp of the army.
    fn defend(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        guard: &[&Unit],
        raid: Option<TileCoord>,
        ours: f64,
        danger: f64,
    ) {
        let Some(raid) = raid else {
            if !self.due("camp", v.now, 6) {
                return;
            }
            let mut strays: BTreeMap<TileCoord, Vec<&Unit>> = BTreeMap::new();
            for u in guard {
                let post = self.war.post(v, u.tile());
                if !near(u.tile(), post, 20) {
                    strays.entry(post).or_default().push(u);
                }
            }
            for (post, units) in strays {
                let to = self.standable(v, post);
                self.march(o, v.now, &units, to, 14, false);
            }
            return;
        };
        let base = v.hold(raid);
        // A man who already strikes somebody needs no order; a small raid does not move everybody.
        let mut free: Vec<&Unit> = guard
            .iter()
            .filter(|u| u.state.attack_target.is_none() && !self.of(u.kind()).siege)
            .copied()
            .collect();
        free.sort_by_key(|u| (distance_squared(u.tile(), raid), u.id()));
        let mut sum = self.worth(
            guard
                .iter()
                .filter(|u| u.state.attack_target.is_some() && near(u.tile(), raid, 20))
                .copied(),
        );
        let mut called = Vec::new();
        for u in free {
            if sum > danger * 2.0 + 5.0 {
                break;
            }
            sum += self.of(u.kind()).worth;
            called.push(u);
        }
        let together =
            called.iter().filter(|u| near(u.tile(), raid, 20)).count() * 2 >= called.len();
        if ours >= danger * 0.85 || near(raid, base, 12) && ours >= danger * 0.6 {
            // Whoever runs first into a real raid dies alone: they draw up out of reach first,
            // unless Villagers are dying.
            let gather =
                danger > 8.0 && !together && self.losses.len() < 3 && !near(raid, base, 16);
            let at = if gather { toward(raid, base, 15) } else { raid };
            let to = self.standable(v, at);
            self.march(o, v.now, &called, to, if gather { 6 } else { 3 }, !gather);
        } else {
            let post = self.standable(v, toward(base, raid, 4));
            self.march(o, v.now, &called, post, 4, near(raid,base,14));
        }
    }

    /// Decides who leaves.
    fn muster(&mut self, v: &View<'_>, guard: &[&Unit], alive: &BTreeMap<EntityId, &Unit>) {
        let mut present: Vec<&Unit> = guard
            .iter()
            .filter(|u| v.towns.iter().any(|t| near(u.tile(), *t, 40)))
            .copied()
            .collect();
        present.sort_by_key(|u| (self.of(u.kind()).siege, u.health() > 0.55, u.id()));
        let force = self.worth(present.iter().copied());
        let rams = present.iter().filter(|u| self.of(u.kind()).siege).count();
        let marching: Vec<usize> =
            (0..HOSTS).filter(|i| !self.war.hosts[*i].men.is_empty()).collect();
        let taken: Vec<PlayerId> =
            marching.iter().filter_map(|i| self.war.hosts[*i].victim).collect();
        let free = (0..HOSTS).find(|i| self.war.hosts[*i].men.is_empty());
        let total = v.men.len();
        let camp = self.war.front.map_or(v.home, |f| v.hold(f));
        if marching.is_empty() {
            let discovered = self.known.values().any(|k| k.kind == B::TownCenter);
            let need = if self.war.launches == 0 && discovered {
                if v.w.map_size().0 <= 176 { 28.0 } else { 62.0 }
            }
                       else { 50.0 + 9.0 * f64::from(self.war.launches.min(7)) };
            let ready = rams >= 2 || self.war.ramless || force > need * 1.8;
            let upgrading = total<110 && v.now<2850 && (v.studying(aoe_sdk::Tech::TwoHandedSwordsman)
                || v.age==Age::Castle && (v.studying(aoe_sdk::Tech::ImperialAge) || v.count>=78));
            if force > need && ready && !upgrading {
                let victim = self.next_victim(v, camp, &[]);
                let foe = victim.map_or(0.0, |p| self.war.strength(Some(p)));
                if force * 0.75 > 1.4 * foe {
                    let stay = (present.len()/10).clamp(4,32);
                    self.launch(v, 0, &present[stay.min(present.len())..], victim);
                }
            }
            return;
        }
        // The next war as soon as the running ones are well manned: a flood has many arms.
        if let Some(free) = free
            && marching.iter().all(|i| self.war.hosts[*i].men.len() >= 70)
            && force > 90.0
            && (rams >= 3 || self.war.ramless)
            && let Some(victim) = self.next_victim(v, camp, &taken).filter(|p| !taken.contains(p))
            && force * 0.75 > 1.3 * self.war.strength(Some(victim))
        {
            let stay = (present.len() / 8).clamp(6, 32);
            self.launch(v, free, &present[stay.min(present.len())..], Some(victim));
            return;
        }
        // Every full company follows the host that needs it most. Half of a small army stays:
        // with a quarter at home the next neighbour walked in (r3_122).
        let stay = (total / 12).clamp(4, 30);
        let company = if rams >= 2 || total < 50 { 9 } else { 17 };
        if present.len() >= stay + company
            && let Some(i) = marching.iter().copied().min_by_key(|i| self.war.hosts[*i].men.len())
        {
            self.war.hosts[i].men.extend(present[stay..].iter().map(|u| u.id()));
            return;
        }
        // One host of two hundred takes one town at a time while the last realms build new ones.
        if let Some(free) = free
            && let Some(big) =
                marching.iter().copied().find(|i| self.war.hosts[*i].men.len() >= 180)
            && let Some(at) = self.war.hosts[big].at
            && let Some(victim) = self.next_victim(v, at, &taken).filter(|p| !taken.contains(p) || self.war.hosts[big].men.len() >= 235)
        {
            let men: Vec<&Unit> =
                self.war.hosts[big].men.iter().filter_map(|id| alive.get(id).copied()).collect();
            if men.len()>=310 || self.worth(men.iter().copied()) * 0.45 > self.war.strength(None) {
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

    /// Whom to attack: the nearest who can still train, unless he is strong, feared or another
    /// host's.
    fn next_victim(&self, v: &View<'_>, from: TileCoord, taken: &[PlayerId]) -> Option<PlayerId> {
        let mut heads: BTreeMap<PlayerId, f64> = BTreeMap::new();
        for (id, k) in &self.known {
            if (trains(k.kind) || matches!(k.kind, B::Mill | B::House | B::LumberCamp | B::MiningCamp))
                && !self.banned(FOE, u64::from(id.0)) {
                let score = gap(k.at(), from) + 0.4 * gap(k.at(), v.home) - if k.exposed {35.} else {0.}
                    - if k.royal { 64.0 } else if k.kind == B::TownCenter { 24.0 }
                      else if trains(k.kind) { 0.0 } else { -18.0 };
                let entry = heads.entry(k.owner).or_insert(score);
                *entry = entry.min(score);
            }
        }
        heads
            .into_iter()
            .map(|(owner, close)| {
                let castles = self
                    .known
                    .values()
                    .filter(|k| k.owner == owner && k.kind == B::Castle)
                    .count() as f64;
                let mut score =
                    close + (castles * 25.0 + self.war.strength(Some(owner)) * 0.4).min(120.0);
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

    /// The earliest known town is a fallback when the King is hidden.
    fn choose(&self, host: &Host, from: TileCoord, rams: bool, strong: bool) -> Option<EntityId> {
        let founding = self.known.iter()
            .filter(|(_, k)| Some(k.owner) == host.victim && k.kind == B::TownCenter)
            .map(|(id, _)| *id).min();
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
                    && (k.exposed || !forts.iter().any(|f| near(*f, k.at(), 11)))
            })
            .min_by_key(|(id, k)| {
                let extra = match k.kind {
                    _ if k.exposed && near(k.at(),from,32) => -160,
                    _ if k.royal && strong => -138,
                    B::TownCenter if strong && founding == Some(**id) => -102,
                    B::TownCenter => -46,
                    B::Castle => 20,
                    B::Dock => 25,
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -6,
                    B::Monastery | B::Market | B::Wonder => 6,
                    B::House => 90,
                    _ => 60,
                };
                let aimed = self.war.hosts.iter().filter(|h|h.target==Some(**id)).count();
                let extra = extra + 88 * aimed as i64;
                let same = if host.target == Some(**id) { 25 } else { 0 };
                (gap(k.at(), from) as i64 + extra - same, **id)
            })
            .map(|(id, _)| *id)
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
                    eprintln!("{now}s {} men turn from {:?} to {next:?}", men.len(), host.victim);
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
        let engines: Vec<&Unit> =
            group.iter().filter(|u| self.of(u.kind()).siege).copied().collect();

        // The camera alternates between home, scouts and different fronts.
        // When it pans away, resuming the long march would cancel the
        // formation that is just getting into contact (Izmir, game -5).
        if now < host.committed_until && v.w.visibility(at) != Visibility::Visible {
            return;
        }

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
            * if engines.len() >= 2 { 0.5 } else { 1.0 };
        let theirs = self.worth(close.iter().copied()) + arrows;
        let whole = self.worth(men.iter().copied());
        // Men on foot who turn their backs die without a blow: an even fight is fought.
        let engaged = close.iter().any(|e| near(e.tile(),at,10));
        if !engaged && (men.len() < 7 || (theirs > 6.0 && whole < theirs * 0.75)) {
            eprintln!("{now}s {} men go back, {whole:.0} against {theirs:.0}", men.len());
            if let Some(p) = host.victim.take() {
                self.war.feared.insert(p, now + 300);
            }
            self.war.pause = now + 40;
            let to = self.standable(v, self.war.post(v, at));
            for u in men {
                self.war.sent.remove(&u.id());
            }
            self.march(o, now, men, to, 5, false);
            host.men.clear();
            host.at = None;
            return;
        }
        // The tail walks after the head.
        if !late.is_empty() {
            let to = self.standable(v, at);
            self.march(o, now, &late, to, 6, true);
        }
        let hewers = group.len() - engines.len();
        let strong = hewers >= 10 && !engines.is_empty()
            || hewers >= if v.eco.has_researched(aoe_sdk::Tech::LongSwordsman) { 21 } else { 32 };

        // --- An enemy army comes first: whoever only chops at a house turns round.
        let clash: Vec<&Unit> = close
            .iter()
            .filter(|e| strong || !self.covered(e.tile(), 9))
            .copied()
            .collect();
        let contact = clash.len() >= 3;
        if contact {
            host.committed_until = now + 40;
        }
        let fighting = contact || (host.clash > 0 && now < host.clash + 10);
        if contact && now >= host.clash + 5 {
            host.clash = now;
            let ids: BTreeSet<EntityId> = clash.iter().map(|e| e.id()).collect();
            let some: Vec<TileCoord> =
                clash.iter().step_by(clash.len().div_ceil(40).max(1)).map(|e| e.tile()).collect();
            let mut free: Vec<EntityId> = group
                .iter()
                .filter(|u| {
                    !self.of(u.kind()).siege
                        && u.state.attack_target.is_none_or(|t| !ids.contains(&t) &&
                            !self.known.get(&t).is_some_and(|k| matches!(k.kind,B::TownCenter | B::Castle)))
                        && some.iter().any(|e| near(*e, u.tile(), 16))
                })
                .map(|u| u.id())
                .collect();
            if !free.is_empty()
                && let Some(to) = mean(clash.iter().copied())
            {
                let to = some.iter().min_by_key(|e| (distance_squared(**e, to), **e));
                let to = self.standable(v, to.copied().unwrap_or(at));
                // Give a formation time to reach the enemy. Reinforcements
                // from the rear can advance independently.
                free.retain(|id| self.war.sent.get(id).is_none_or(|(goal, sent)| {
                    now >= sent + 18 || !near(*goal, to, 5)
                        || v.w.unit(*id).is_some_and(|u| u.idle())
                }));
                for id in &free {
                    self.war.sent.insert(*id, (to, now));
                }
                if !free.is_empty() {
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
        }

        // --- The next building.
        let last = host.target;
        host.target = self.choose(host, at, engines.len() >= 2 || self.war.ramless, strong);
        let Some((id, k)) = host.target.and_then(|id| self.known.get(&id).map(|k| (id, *k))) else {
            // A small column can fight the garrison in the field while
            // lacking the strength to assault the fort itself.
            if fighting {
                host.mood = "fighting";
                return;
            }
            self.hunt_down(v, o, host, &group, at);
            return;
        };
        let distance = gap(at, k.at()) as i64;
        if last != host.target || distance + 3 < host.best || fighting {
            host.best = if last == host.target { host.best.min(distance) } else { distance };
            host.since = now;
        } else if now > host.since + if distance < 17 { 200 } else { 130 } {
            // Shuffling at a river or before a wall is no progress: take another realm.
            eprintln!("{now}s stalled before {:?} at {:?}", k.kind, k.at());
            self.ban(FOE, u64::from(id.0), now + 240);
            if let Some(p) = host.victim.take() {
                self.war.feared.insert(p, now + 400);
            }
            host.target = None;
            return;
        }
        let shown = v.w.building(id).is_some_and(|b| b.visible && !b.mine);
        // A distracted army can spend minutes chopping houses in
        // bowshot. Keep the rams and part of the vanguard on the seat.
        let seat = matches!(k.kind, B::TownCenter | B::Castle);
        if shown && seat && (strong || k.exposed) && distance <= 26 {
            host.committed_until = now + 40;
            host.mood = "breaching";
            let limit = if k.exposed {hewers.clamp(4,12)} else if fighting && !k.royal { hewers / 4 } else { hewers / 2 };
            let mut candidates: Vec<_> = group.iter()
                .filter(|u| !self.of(u.kind()).siege && !self.of(u.kind()).ranged)
                .filter(|u| near(u.tile(), k.at(), if fighting {12} else {22}))
                .collect();
            candidates.sort_unstable_by_key(|u| {
                (u.state.attack_target != Some(id), distance_squared(u.tile(), k.at()), u.id())
            });
            let mut attackers = Vec::new();
            for u in engines.iter().copied().chain(candidates.into_iter().take(limit.min(28)).copied()) {
                if u.state.attack_target != Some(id) && self.fresh(u,k.at(),now,4) {
                    attackers.push(u.id());
                }
            }
            if !attackers.is_empty() {
                let order = Order::AttackSelection {units: attackers,target:id};
                self.send(o,order,"breach",FOE,u64::from(id.0));
            }
            if !fighting {
                let to = self.standable(v, toward(k.at(),at,3));
                let rest:Vec<_> = group.iter().copied().filter(|u| !self.of(u.kind()).siege &&
                    u.state.attack_target!=Some(id) && self.war.sent.get(&u.id()).is_none_or(|x|x.1!=now)).collect();
                self.march(o,now,&rest,to,3,true);
            }
            return;
        }
        if shown && near(k.at(), at, 20) {
            host.mood = "siege";
            // Before a fort the men follow the rams: whoever comes first gets all the arrows.
            let storm = fort(k.kind) && !engines.is_empty();
            let led = !storm || engines.iter().any(|u| near(u.tile(), k.at(), 7));
            let mut hands = Vec::new();
            let mut behind = Vec::new();
            for u in &group {
                if u.state.attack_target == Some(id) {
                    continue;
                }
                if self.of(u.kind()).siege {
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
                let post = self.standable(v, toward(k.at(), at, 13));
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
        if group.len()<52 && late.len() * 3 > men.len() && now >= host.hurry {
            if host.waiting == 0 {
                host.waiting = now;
            }
            if now < host.waiting + 35 {
                return;
            }
            host.hurry = now + 120;
        }
        host.waiting = 0;
        // In legs, so that the swords do not leave the rams behind. A leg stands until it is
        // walked: with a new goal in every decision the ranks formed up again and again.
        let ahead = mean(engines.iter().copied()).unwrap_or(at);
        if let Some((leg, for_whom, since)) = host.leg
            && for_whom == id
            && now < since + 50
            && !self.banned(GOAL,key(leg))
            && !near(ahead, leg, 8)
        {
            self.march(o, now, &group, leg, if distance < 30 { 2 } else { 5 }, true);
            return;
        }
        let leg = if gap(at, k.at()) > 36.0 {
            toward(ahead, k.at(), 26)
        } else {
            toward(k.at(), at, if seat && strong { 2 } else { 4 })
        };
        let leg = self.reach(v, o, at, leg, k.at());
        host.leg = Some((leg, id, now));
        self.march(o, now, &group, leg, if distance < 30 { 2 } else { 5 }, true);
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
        if let Some((player,place,_))=self.pact.former && host.victim.is_none()
            && !near(place,at,10)
        {
            // The Market was disclosed by the alliance. Scout the town
            // until a seat is actually found in the realm view.
            host.mood="seeking market";
            let to=self.reach(v,o,at,toward(at,place,(gap(at,place) as i32).min(36)),place);
            self.march(o,v.now,group,to,4,true);
            if self.conquered.contains(&player) { self.pact.former=None; }
            return;
        }
        // Only what lies under his arrows is left and there are no rams to open it.
        let seat = self
            .known
            .values()
            .filter(|k| Some(k.owner) == host.victim && fort(k.kind))
            .map(Known::at)
            .min_by_key(|k| (distance_squared(*k, at), *k));
        if let Some(seat) = seat
            && !near(seat, at, 24)
        {
            host.mood = "closing in";
            let to = self.reach(v, o, at, toward(seat, at, 18), seat);
            self.march(o, v.now, group, to, 5, true);
            return;
        }
        let blocked = seat.is_some();
        let game = self
            .war
            .prey
            .values()
            .filter(|p| {
                near(p.1, at, if blocked { 26 } else { 50 })
                    || !blocked && Some(p.0) == host.victim
            })
            .map(|p| p.1)
            .filter(|t| !self.covered(*t, 9))
            .min_by_key(|t| (distance_squared(*t, at), *t));
        if let Some(tile) = game {
            host.mood = "hunting";
            let to = self.reach(v, o, at, tile, tile);
            self.march(o, v.now, group, to, 3, true);
            return;
        }
        if blocked {
            host.mood = "waiting for engines";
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
    pub(super) fn march(
        &mut self,
        o: &mut Out<'_>,
        now: u64,
        units: &[&Unit],
        to: TileCoord,
        slack: i32,
        fight: bool,
    ) {
        let mut parties: BTreeMap<(bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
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
            let siege = self.of(u.kind()).siege;
            let cell = (siege, u.tile().x.div_euclid(32), u.tile().y.div_euclid(32));
            parties.entry(cell).or_default().push(u.id());
        }
        let mut parties: Vec<_> = parties.into_iter().collect();
        parties.sort_by_key(|(_,p)|std::cmp::Reverse(p.len()));
        // Enormous formations can take longer to assemble than the
        // entire walk. Divide a crowded staging point into companies.
        let mut calls=0;
        for ((siege, _, _), party) in parties {
          for company in party.chunks(54) {
            if calls>=10 || o.sent>=80 {return;}
            calls+=1;
            let units=company.to_vec();
            for id in &units {
                self.war.sent.insert(*id, (to, now));
            }
            let order = Order::FormationMove {
                units,
                formation: Formation::Box,
                to,
                queued: false,
                attack_move: fight && !siege,
            };
            self.send(o, order, "march", GOAL, key(to));
          }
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
                // The country round home is where the first towns will stand: it is seen first.
                let land = if v.now < 1500 { gap(tile, v.home) as u64 * 3 } else { 0 };
                spots.push((seen + fog + close + land + gap(tile, from) as u64 * 4, tile));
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

    /// The rider looks for sheep, then for land and enemies; later a few soldiers look too.
    fn scout(&mut self, v: &View<'_>, o: &mut Out<'_>, alive: &BTreeMap<EntityId, &Unit>) {
        let now = v.now;
        if !(60..1620).contains(&now)
            && let Some(spy) = self.war.spy.and_then(|id| v.w.unit(id)).filter(|u| u.alive())
        {
            if now < 60 && !self.war.no_auto {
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
                        let at = TileCoord::new(
                            v.home.x + (a.cos() * r) as i32,
                            v.home.y + (a.sin() * r) as i32,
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
        // While no victim is known soldiers go to unseen corners, each alone; a grown army always
        // spares some eyes for the next one.
        let rivals: BTreeSet<PlayerId> = self
            .known
            .iter()
            .filter(|(id, k)| trains(k.kind) && !self.banned(FOE, u64::from(id.0)))
            .map(|(_, k)| k.owner)
            .collect();
        let men = v.men.len();
        let wanted = if now < 1200 || men < 14 {
            0
        } else if rivals.is_empty() {
            (men / 8).clamp(2, 14)
        } else if rivals.len() < 3 && men >= 45 {
            (men / 45).clamp(1, 4)
        } else {
            0
        };
        while self.war.eyes.len() > wanted {
            self.war.eyes.pop_last();
        }
        if self.war.eyes.len() < wanted {
            let mut pool: Vec<(bool, EntityId, TileCoord)> = v
                .men
                .iter()
                .filter(|u| !self.of(u.kind()).siege && !self.war.eyes.contains_key(&u.id()))
                .map(|u| (!self.of(u.kind()).rider, u.id(), u.tile()))
                .collect();
            pool.sort_unstable();
            for (_, id, at) in pool.into_iter().take(wanted - self.war.eyes.len()) {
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

    /// The view covers 128 tiles: the towns and the hosts in turn, the scout when nothing else
    /// is on.
    fn look(&mut self, v: &View<'_>, o: &mut Out<'_>, hit: bool) {
        if let Some(at)=self.watch.focus {o.orders.focus_view(Some(at));return;}
        if let Some(capital) = self.court.capital
            && self.court.watch_until > v.now
            && v.w.visibility(capital) != Visibility::Visible
        {
            o.orders.focus_view(Some(capital));
            return;
        }
        if !self.due("look", v.now, if v.men.len()>=150 {2} else {4}) {
            return;
        }
        self.war.looks += 1;
        let n = self.war.looks;
        let fields: Vec<TileCoord> = self
            .war
            .hosts
            .iter()
            .filter_map(|h| h.at)
            .chain(self.grab.treks.iter().map(|t| t.at))
            .collect();
        let eyes: Vec<TileCoord> =
            self.war.eyes.keys().filter_map(|id| v.w.unit(*id)).map(|u| u.tile()).collect();
        let tile = if let Some(capital) = self.court.capital
            && (n % 6 == 0 || self.court.watch_until > v.now)
        {
            capital
        } else if n % 3 == 0 || (hit && n % 2 == 0) {
            let i = self.war.next_town % v.towns.len().max(1);
            self.war.next_town += 1;
            v.towns.get(i).copied().unwrap_or(v.home)
        } else if !eyes.is_empty() && (fields.is_empty() || n % 4 == 1) {
            let i = self.war.next_eye % eyes.len();
            self.war.next_eye += 1;
            eyes[i]
        } else if !fields.is_empty() {
            let i = self.war.next_front % fields.len();
            self.war.next_front += 1;
            fields[i]
        } else if hit || v.now < 60 {
            v.home
        } else {
            self.war.spy.and_then(|id| v.w.unit(id)).map_or(v.home, |u| u.tile())
        };
        o.orders.focus_view(Some(tile));
    }
}
