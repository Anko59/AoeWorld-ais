//! The flood. The army camps in the town next to the enemy. When it is clearly stronger than the
//! nearest realm and has rams, it goes for its seats, the crippled ones first; whoever is trained
//! follows in companies. A raid on any town is met by those at hand, then by the nearest host.
use super::{Ai, FOE, GOAL, Known, NONE, Out, SITE, View, fort, gap, key, near, toward, trains};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, PlayerId, TileCoord, Unit, UnitKind as U,
    Visibility, World, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const HOSTS: usize = 5;

#[derive(Default)]
struct Wing {
    men: BTreeSet<EntityId>,
    mark: Option<(PlayerId,TileCoord)>,
    visited: Vec<(TileCoord,u64)>,
    recall: u64,
    location: Option<TileCoord>,
    release: u64,
}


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
}

#[derive(Default)]
pub struct War {
    hosts: [Host; HOSTS],
    wing: Wing,
    household: BTreeSet<EntityId>,
    launches: u32,
    pub spy: Option<EntityId>,
    pub ramless: bool,
    no_auto: bool,
    feared: BTreeMap<PlayerId, u64>,
    pause: u64,
    /// Who was sent where, and when.
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    foes: BTreeMap<EntityId, Foe>,
    prey: BTreeMap<EntityId, (PlayerId, TileCoord, u64)>,
    /// The raid on our land: strength, place, when.
    alarm: Option<(f64, TileCoord, u64)>,
    danger: f64,
    // Damage to a seat is actionable even when no enemy unit is in view.
    health: BTreeMap<EntityId, (u16,u64)>,
    breach: Option<TileCoord>,
    /// The nearest enemy building to any of our towns.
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
    pub fn front(&self) -> Option<TileCoord> {
        self.front
    }
    pub fn riders(&self) -> usize {
        self.foes.values().filter(|f| f.rider).count()
    }
    pub fn victims(&self) -> BTreeSet<PlayerId> {
        self.hosts.iter().filter_map(|h| h.victim).chain(self.wing.mark.map(|m|m.0)).collect()
    }
    /// Peace: nobody marches at a friend.
    pub fn forgive(&mut self, friend: PlayerId) {
        for h in &mut self.hosts {
            if h.victim == Some(friend) {
                h.victim = None;
                h.target = None;
            }
        }
        if self.wing.mark.is_some_and(|m|m.0==friend) {self.wing.recall=0;}
        self.foes.retain(|_, f| f.owner != friend);
        self.prey.retain(|_, p| p.0 != friend);
    }
    /// The camp of the men at home: in the town next to the war, on the enemy's side.
    pub fn post(&self, v: &View<'_>, from: TileCoord) -> TileCoord {
        match self.front {
            Some(f) => {
                let camp = v.hold(f);
                let base = if near(camp, from, 90) { camp } else { v.hold(from) };
                toward(base, f, 4)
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
        if let Some(owner)=owner {
            return self.foes.values().filter(|f|f.owner==owner).map(|f|f.worth).sum();
        }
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

/// Who fights, among those under a roof.
fn soldier(kind: U) -> bool {
    !matches!(
        kind,
        U::Villager
            | U::King
            | U::Steward
            | U::Vassal
            | U::Governor
            | U::Engineer
            | U::Scout
            | U::Monk
            | U::Captain
            | U::Admiral
            | U::Abbot
            | U::Ranger
            | U::Marshal
            | U::Chancellor
            | U::Merchant
            | U::HighAdmiral
    )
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
    /// A conquered province can be hundreds of tiles from the palace.
    /// Keep a local force even when the frontier appears quiet. Replace
    /// distant guards with nearby recruits, leaving active columns intact.
    fn household(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        alive: &BTreeMap<EntityId, &Unit>,
        away: &mut BTreeSet<EntityId>,
    ) {
        let seat = self.court.seat.unwrap_or(v.home);
        let danger = v.foes.iter().filter(|u| {
            near(seat, u.tile(), 40) && self.armed(v, u)
        });
        let strike = danger.clone().min_by_key(|u| distance_squared(seat, u.tile()));
        let count = danger.count();
        let in_transit=self.court.goal.is_some();
        let escort=if in_transit {(alive.len()/5).min(20)} else {0};
        let quota=(alive.len().saturating_sub(67)/6).min(320).max(escort);
        if quota == 0 && count < 10 {
            self.war.household.clear();
            return;
        }
        let hot = count>=10 || in_transit && count>=3;
        if self.due("guard", v.now, if hot || in_transit { 4 } else { 14 }) {
            let goal = if hot { quota.max(count * 2 + 20) } else { quota };
            let mut candidates: Vec<_> = v.men.iter().filter_map(|u| {
                let id = u.id();
                let far = distance_squared(u.tile(), seat);
                let out = away.contains(&id);
                if self.of(u.kind()).siege || (out && far > if hot { 70*70 } else { 18*18 }) {
                    return None;
                }
                let penalty = if self.war.household.contains(&id) { 0 }
                    else if out && !hot { 1600 } else { 225 };
                Some((far + penalty, id))
            }).collect();
            candidates.sort_unstable();
            self.war.household.clear();
            for (_, id) in candidates.into_iter().take(goal) {
                if away.contains(&id) {
                    for h in &mut self.war.hosts { h.men.remove(&id); }
                    self.war.eyes.remove(&id);
                }
                self.war.household.insert(id);
            }
        }
        let troops: Vec<_> = self.war.household.iter()
            .filter_map(|id| alive.get(id).copied()).collect();
        away.extend(self.war.household.iter().copied());
        if troops.is_empty() || (!hot && !self.due("palace", v.now, 6)) { return; }
        let clash = strike.is_some_and(|u| near(seat,u.tile(),if hot { 17 } else { 10 }));
        let goal = match strike {
            Some(u) if clash => u.tile(),
            Some(u) => toward(seat,u.tile(),6),
            None => seat,
        };
        let slack = if clash {2} else if in_transit {5} else {9};
        if troops.iter().any(|u| !near(u.tile(),goal,slack)) {
            let to = self.standable(v,goal);
            self.march(o,v.now,&troops,to,slack,clash);
        }
    }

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
        self.war.foes.retain(|id,f|now < f.at + if f.rider {340} else {205}
            && (f.at==now || !v.w.unit(*id).is_some_and(|u|u.mine)));
        self.war.prey.retain(|_, p| {
            now < p.2 + 200 && (now < p.2 + 3 || v.w.visibility(p.1) != Visibility::Visible)
        });
        self.war.feared.retain(|_, until| *until > now);
        if self.due("front", now, if v.count > 240 { 38 } else { 20 }) {
            // Measured a little from home too, so that it does not jump about.
            self.war.front = self
                .known
                .values()
                .filter(|k| !harmless(k.kind))
                .map(Known::at)
                .min_by_key(|k| ((gap(*k, v.hold(*k)) + 0.3 * gap(*k, v.home)) as i64, *k));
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
        self.household(v, o, &alive, &mut away);
        let mut guard: Vec<&Unit> = v.men.iter().filter(|u| !away.contains(&u.id())).collect();

        // --- The raid on our land.
        let forts: Vec<TileCoord> =
            self.known.values().filter(|k| fort(k.kind)).map(Known::at).collect();
        let holdings: Vec<TileCoord> = v
            .b
            .iter()
            .filter(|b| !matches!(b.kind(), B::Farm | B::House | B::Road))
            .map(|b| b.center())
            .filter(|c| !near(*c, v.home, 18) && !forts.iter().any(|f| near(*f, *c, 13)))
            .collect();
        let raiders: Vec<&Unit> = v
            .foes
            .iter()
            .filter(|e| self.armed(v, e))
            .filter(|e| {
                near(e.tile(), v.home, 31) || v.towns.iter().any(|t|near(e.tile(), *t, 21))
                    || holdings.iter().any(|t| near(e.tile(), *t, 14))
            })
            // Men who stand at their own fort raid nobody, unless it is built in our yard.
            .filter(|e| {
                near(e.tile(), v.hold(e.tile()), 14)
                    || !forts.iter().any(|f| near(*f, e.tile(), 10))
            })
            .take(460)
            .collect();
        // The town with the strongest raid counts, not the mean of two; the King's counts double.
        let mut raids: BTreeMap<TileCoord, (f64, TileCoord, i64)> = BTreeMap::new();
        for e in &raiders {
            let town = v.hold(e.tile());
            let away = distance_squared(e.tile(), town);
            let raid = raids.entry(town).or_insert((0.0, e.tile(), away));
            let threat = self.of(e.kind());
            let weight = if threat.siege { 3.0 } else { threat.worth };
            raid.0 += weight * (0.3 + 0.7 * f64::from(e.health()));
            if away < raid.2 {
                (raid.1, raid.2) = (e.tile(), away);
            }
        }
        let mut worst=0;
        self.war.breach=None;
        for b in v.b.iter().filter(|b|super::court::seat(b)) {
            let pos=b.center();
            let hp=b.state.hp;
            let (last,until)=self.war.health.entry(b.id()).or_insert((hp,0));
            let hit=u32::from(last.saturating_sub(hp));
            if hit>0 {*until=now+12;}
            *last=hp;
            if now>=*until {continue;}
            if hit>=worst {
                self.war.breach=Some(pos);
                worst=hit;
            }
            if raids.values().any(|r|near(r.1,pos,16)) {continue;}
            let base=v.hold(pos);
            let severity=if hit>=100 {9.0} else {4.0};
            raids.entry(base).or_insert((severity,pos,0));
        }
        let court = self.court.seat;
        let weight = |raid: &(f64, TileCoord, i64)| {
            raid.0 * if court.is_some_and(|c| near(c, raid.1, 24)) { 2.0 } else { 1.0 }
        };
        if let Some((worth, at, _)) = raids.values().max_by(|a, b| weight(a).total_cmp(&weight(b)))
        {
            self.war.alarm = Some((*worth, *at, now));
        }
        let alarm = self.war.alarm.filter(|a| now < a.2 + 14);
        self.war.danger = alarm.map_or(0.0, |a| a.0);
        let danger = self.war.danger;
        self.outliers(v,o,&mut guard);
        if let Some((_,raid,_))=alarm {
            // A smaller raid often walks into an undefended town while
            // the entire reserve is marching away to the main battle.
            // Keep the nearest local units there until the threat leaves.
            if let Some((_,pos,_))=raids.values()
                .filter(|r|r.0>=1.2 && !near(r.1,raid,32))
                .max_by(|a,b|weight(a).total_cmp(&weight(b))).copied() {
                let threat=raids.values().filter(|r|near(r.1,pos,18)).map(|r|r.0).sum::<f64>();
                let mut local:Vec<_>=guard.iter().copied().filter(|u| {
                    let p=u.tile();
                    near(p,pos,31) && distance_squared(p,pos)<distance_squared(p,raid)
                        && !self.of(u.kind()).siege
                }).collect();
                local.sort_unstable_by_key(|u|(distance_squared(u.tile(),pos),u.id()));
                let king=court.is_some_and(|c|near(c,raid,19));
                local.truncate(super::plan::secondary_guard(guard.len(),threat,king));
                if !local.is_empty(){
                    let force=self.worth(local.iter().copied())+self.battery.near(pos,21);
                    self.defend(v,o,&local,Some(pos),force,threat);
                    let busy:BTreeSet<_>=local.iter().map(|u|u.id()).collect();
                    guard.retain(|u|!busy.contains(&u.id()));
                }
            }
        }
        let covering=alarm.map_or(0.0,|(_,raid,_)| {
            let household=self.war.household.iter().filter_map(|id|alive.get(id).copied())
                .filter(|u|near(u.tile(),raid,27));
            self.worth(household)+self.battery.near(raid,24)
        });
        let mut ours = self.worth(guard.iter().copied().filter(|u|
            alarm.is_none_or(|(_,at,_)|near(u.tile(),at,55))))+covering;
        if let Some((_, raid, _)) = alarm
            && danger > 4.0
            && ours < danger * 1.2 + 3.0
            && self.due("relief", now, 8)
        {
            // A soldier near the raid may be at the back of a very distant
            // column. Compare individual arrival times across all columns.
            let royal=court.is_some_and(|p|near(p,raid,24));
            let max=if royal {145} else if danger>=18. {95} else {56};
            let mut candidates=Vec::new();
            for (i,h) in self.war.hosts.iter().enumerate() {
                for id in &h.men {
                    let Some(&u)=alive.get(id) else {continue;};
                    let t=self.of(u.kind());
                    if t.siege || !near(u.tile(),raid,max) {continue;}
                    let occupied=u.state.attack_target.is_some() && !near(u.tile(),raid,15);
                    let d=distance_squared(u.tile(),raid)/if t.rider {2} else {1};
                    candidates.push((occupied,d,i,*id));
                }
            }
            candidates.sort_unstable();
            for (busy,d,i,id) in candidates {
                if ours>danger*if royal {1.65} else {1.35}+3. {break;}
                if busy && (!royal || d>55*55) {continue;}
                let u=alive[&id];
                ours+=self.of(u.kind()).worth;
                self.war.hosts[i].men.remove(&id);
                self.war.sent.remove(&id);
                guard.push(u);
            }
        }
        // Whoever is still on his way home does not fight yet.
        let present = alarm.map_or(ours, |(_, raid, _)| {
            let yard = v.hold(raid);
            let here =
                guard.iter().filter(|u| near(u.tile(), raid, 30) || near(u.tile(), yard, 30));
            // The arrows of the town fight with us.
            self.worth(here.copied()) + covering + if near(yard, raid, 14) { 5.0 } else { 0.0 }
        });
        // --- Those who wait under a roof come out together, or the others join them.
        let raid = alarm.map(|a| a.1);
        let under: Vec<(EntityId, EntityId, f64)> = v
            .b
            .iter()
            .filter(|b| b.complete() && raid.is_none_or(|at| near(b.center(), at, 45)))
            .flat_map(|b| b.garrison().iter().map(move |g| (b.id(), g.id, g.kind)))
            .filter(|(_, _, kind)| soldier(*kind))
            .map(|(b, id, kind)| (b, id, self.of(kind).worth))
            .collect();
        let hidden: f64 = under.iter().map(|x| x.2).sum();
        let all = present + hidden;
        let gate = raid.is_some_and(|at| near(at, v.hold(at), 12));
        let sally = raid.is_none() || all >= danger * if gate { 0.8 } else { 1.0 };
        if sally {
            for (building, unit, _) in under.into_iter().take(30) {
                let order = Order::Ungarrison { building, unit: Some(unit) };
                self.send(o, order, "sally", NONE, 0);
            }
        }
        // A chase must not end under the arrows of an enemy fort: only hosts go there.
        let hot: Vec<TileCoord> =
            self.known.values().filter(|k| fort(k.kind) && !k.weak).map(Known::at).collect();
        let (burnt, steady): (Vec<&Unit>, Vec<&Unit>) = guard.iter().copied().partition(|u| {
            !near(u.tile(), v.hold(u.tile()), 14) && hot.iter().any(|f| near(*f, u.tile(), 10))
        });
        if let Some(first) = burnt.first() {
            let to = self.standable(v, v.hold(first.tile()));
            self.march(o, now, &burnt, to, 4, false);
        }
        // Do not pull back through an enemy once the two lines touch.
        // In that case the free ranks reinforce the men in contact.
        let engaged=steady.iter().filter(|u|u.state.attack_target.is_some()).take(4).count()>=4;
        let outdone = danger > 5.0 && all < danger * if gate { 0.52 } else { 0.77 };
        if let Some(at) = raid
            && !engaged && (outdone || hidden > 0.0 && !sally)
        {
            self.withdraw(v, o, &steady, at);
        } else {
            self.defend(v, o, &steady, raid, all, danger);
        }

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

    /// Against a much stronger raid nobody fights alone: men on foot go under the nearest roof and
    /// wait for the others, the rest gather in the town behind.
    fn withdraw(&mut self, v: &View<'_>, o: &mut Out<'_>, guard: &[&Unit], raid: TileCoord) {
        let roofs: Vec<(EntityId, TileCoord, usize)> = v
            .b
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Castle))
            .map(|b| {
                // Villagers find a place too: they shoot.
                let room = usize::from(b.garrison_capacity()).saturating_sub(b.garrison().len() + 4);
                (b.id(), b.center(), room)
            })
            .collect();
        let mut room: Vec<usize> = roofs.iter().map(|r| r.2).collect();
        let mut groups: BTreeMap<usize, Vec<EntityId>> = BTreeMap::new();
        let mut rest: Vec<&Unit> = Vec::new();
        for u in guard {
            let at = u.tile();
            if !near(at, raid, 34) {
                continue;
            }
            let t = self.of(u.kind());
            let roof = (0..roofs.len())
                .filter(|i| room[*i] > 0 && near(roofs[*i].1, at, 30))
                .min_by_key(|i| (distance_squared(roofs[*i].1, at), *i))
                .filter(|_| !t.siege && !t.rider);
            match roof {
                Some(i) => {
                    room[i] -= 1;
                    if self.fresh(u, roofs[i].1, v.now, 8) {
                        groups.entry(i).or_default().push(u.id());
                    }
                }
                None => rest.push(u),
            }
        }
        for (i, units) in groups {
            let order = Order::GarrisonSelection { units, building: roofs[i].0 };
            self.send(o, order, "withdraw", NONE, 0);
        }
        let behind = v
            .towns
            .iter()
            .copied()
            .filter(|t| !near(*t, raid, 28))
            .min_by_key(|t| (distance_squared(*t, raid), *t));
        if let Some(town) = behind
            && !rest.is_empty()
        {
            let to = self.standable(v, toward(town, raid, 5));
            self.march(o, v.now, &rest, to, 8, false);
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
                if !near(u.tile(), post, 12) {
                    strays.entry(post).or_default().push(u);
                }
            }
            for (post, units) in strays {
                let to = self.standable(v, post);
                self.march(o, v.now, &units, to, 7, false);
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
        let wave=danger>=4.0 || v.foes.iter().filter(|e|self.armed(v,e) && near(e.tile(),raid,15)).take(4).count()>=4;
        if wave {
            // The first few men in sight are the head of a column. Bring
            // the guard as a whole. Let a larger force enter our fire.
            let troops:Vec<_>=guard.iter().copied().filter(|u| {
                !self.of(u.kind()).siege && u.state.attack_target.is_none()
                    && (guard.len()<90 || near(u.tile(),raid,60) || danger>40.0)
            }).collect();
            let at_seat=near(raid,base,10);
            let close=guard.iter().filter(|u|near(u.tile(),raid,9)).take(6).count();
            let charge=at_seat || close>=5 || self.losses.len()>=3
                || (ours>=danger*1.65 && danger>=14.0);
            let destination=if charge {raid} else {toward(base,raid,3)};
            let to=self.standable(v,destination);
            self.march(o,v.now,&troops,to,if charge {2} else {5},charge);
        } else {
            let to=self.standable(v,raid);
            self.march(o,v.now,&called,to,2,true);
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
            let battery=self.battery.near(camp,39);
            let force=force+battery.min(force*0.39);

            if force < 24.0 || present.len()<13 {return;}
            let victim=self.next_victim(v,camp,&[]);
            let settlements=self.known.values().filter(|k|Some(k.owner)==victim &&
                matches!(k.kind,B::Castle|B::TownCenter));
            let close=settlements.clone().any(|k|near(k.at(),camp,105));
            let easy=settlements.clone().any(|k|k.weak && near(k.at(),camp,105));
            let keep=settlements.clone().any(|k|k.kind==B::Castle && !k.weak);
            let edge=v.eco.has_researched(aoe_sdk::Tech::TwoHandedSwordsman) ||
                v.eco.has_researched(aoe_sdk::Tech::Champion) ||
                v.age==Age::Imperial && self.town.host[2]>8;
            let young=v.age==Age::Castle && v.now<2640;
            let force_needed=if easy && !keep {25.} else if !close {
                if victim.is_some() {45.} else {57.}
            } else if young {
                if v.w.map_size().0<=176 {35.} else {46.}
            } else if edge {31.} else {38.};
            let foe=self.war.strength(victim);
            let failed=victim.is_some_and(|p|self.war.feared.contains_key(&p));
            let need=force_needed+if failed {22.} else {0.};
            let rush=close && !keep && !failed && force>foe*2.15+11. &&
                (edge || easy || !young || v.eco.has_researched(aoe_sdk::Tech::LongSwordsman));
            let ready=rams>=2 || self.war.ramless || rush ||
                rams==1 && force>need*1.04 || force>need*if keep {1.7} else {1.32};
            // Limit unsupported attacks in the window before Imperial.
            let prepared=!young || v.count>=87 || v.now>2130 || force>68. || rush;
            if ready && prepared && force>need && (force>300. || force>foe*1.48+4.) {
                let stay=if total<46 {5} else {(present.len()/5).clamp(7,50)};
                self.launch(v,0,&present[stay.min(present.len())..],victim);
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
            let stay = (present.len() / 4).clamp(10, 60);
            self.launch(v, free, &present[stay.min(present.len())..], Some(victim));
            return;
        }
        // Every full company follows the host that needs it most. Half of a small army stays.
        // Open a second front even without siege. A single column of
        // thousands spends too much of its march waiting for its own tail.
        let stay = (total / 4).clamp(12, 80);
        if let Some(i) = free
            && present.len() >= stay + 90
            && marching.iter().all(|j| self.war.hosts[*j].men.len() >= 170)
        {
            let victim = self.next_victim(v, camp, &taken);
            self.launch(v, i, &present[stay..], victim);
            return;
        }
        let company = if marching.iter().any(|i|self.war.hosts[*i].men.len()<38) {8}
            else if rams >= 2 { 12 } else { 20 };
        if present.len() >= stay + company
            && (free.is_none() || marching.iter().any(|i| self.war.hosts[*i].men.len() < 200))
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
            && let Some(victim) = self.next_victim(v, at, &taken)
        {
            let men: Vec<&Unit> =
                self.war.hosts[big].men.iter().filter_map(|id| alive.get(id).copied()).collect();
            if men.len() > 340 || (!taken.contains(&victim) && self.worth(men.iter().copied()) * 0.45 > self.war.strength(None)) {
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
    /// host's. A visible King or a crippled seat draws the hosts from farther away.
    fn next_victim(&self, v: &View<'_>, from: TileCoord, taken: &[PlayerId]) -> Option<PlayerId> {
        let mut heads: BTreeMap<PlayerId, f64> = BTreeMap::new();
        for (id, k) in &self.known {
            if trains(k.kind) && !self.banned(FOE, u64::from(id.0)) {
                let lure = if k.royal {
                    64.0
                } else if k.weak {
                    46.0
                } else if k.kind == B::TownCenter {
                    24.0
                } else {
                    0.0
                };
                let score = gap(k.at(), from) + 0.4 * gap(k.at(), v.home) - lure;
                let entry = heads.entry(k.owner).or_insert(score);
                *entry = entry.min(score);
            }
        }
        for &(owner,at,_) in &v.eco.state.spies.kings {
            if self.conquered.contains(&owner) || !self.crowns.contains_key(&owner) {continue;}
            let score=gap(at,from)+0.4*gap(at,v.home)-106.;
            let entry=heads.entry(owner).or_insert(score);
            *entry=entry.min(score);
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
                    close + (castles * 25.0 + self.war.strength(Some(owner)) * 1.1).min(178.0);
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
        let founding = self
            .known
            .iter()
            .filter(|(_, k)| Some(k.owner) == host.victim && k.kind == B::TownCenter)
            .map(|(id, _)| *id)
            .min();
        let forts: Vec<TileCoord> = self
            .known
            .values()
            .filter(|k| if strong { k.kind == B::Castle && !rams } else { fort(k.kind) })
            .filter(|k| !k.weak)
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
                    _ if k.royal && strong => -138,
                    _ if k.weak => -80,
                    B::TownCenter if strong && founding == Some(**id) => -102,
                    B::TownCenter => -46,
                    B::Castle if strong && rams => -42,
                    B::Castle => 20,
                    B::Dock => 25,
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -6,
                    B::Monastery | B::Market | B::Wonder => 6,
                    B::House => 90,
                    _ => 60,
                };
                let shared = if self.war.hosts.iter().any(|h| h.target == Some(**id)) {
                    if matches!(k.kind, B::Castle | B::TownCenter) { 57 } else { 150 }
                } else { 0 };
                let same = if host.target == Some(**id) { 12 } else { 0 };
                (gap(k.at(), from) as i64 + extra + shared - same, **id)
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

        // --- Is this fight worth it?
        let close: Vec<&Unit> = v.opponents(at,spread+2)
            .filter(|e| e.is_military())
            .collect();
        let arrows = self
            .known
            .values()
            .filter(|k| fort(k.kind) && near(k.at(), at, 11))
            .map(|k| if k.kind == B::WatchTower { 1.5 } else { 5.0 })
            .sum::<f64>()
            * if engines.len() >= 2 { 0.5 } else { 1.0 };
        let theirs = self.worth(close.iter().copied()) + arrows;
        let wing = self.worth(men.iter().copied());
        let whole = wing+self.battery.near(at,spread+4).min(wing*0.6);
        // Men on foot who turn their backs die without a blow: an even fight is fought.
        let contact=group.iter().filter(|u|u.state.attack_target.is_some_and(|id|
            v.w.unit(id).is_some_and(|e|e.is_military() && near(u.tile(),e.tile(),6)))).take(3).count();
        let locked = contact>=2 || close.iter().any(|e| near(e.tile(), at, 6));
        if !locked && (men.len()<7 || (theirs>6.0 && whole<theirs*0.79)) {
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
        let striking=self.worth(group.iter().copied());
        let strong=hewers>=10 && !engines.is_empty() || hewers>=12 && striking>=22.5
            || hewers>=if v.age==Age::Imperial || v.eco.has_researched(aoe_sdk::Tech::LongSwordsman) {19} else {26};

        // --- An enemy army comes first: whoever only chops at a house turns round.
        let clash: Vec<&Unit> = close
            .iter()
            .filter(|e| strong || !self.covered(e.tile(), 9))
            .copied()
            .collect();
        let fighting = clash.len() >= 3 && clash.iter().any(|e| near(e.tile(),at,20));
        if fighting && now >= host.clash + 5 {
            host.clash = now;
            let ids: BTreeSet<EntityId> = clash.iter().map(|e| e.id()).collect();
            let some: Vec<TileCoord> =
                clash.iter().step_by(clash.len().div_ceil(40).max(1)).map(|e| e.tile()).collect();
            let free: Vec<EntityId> = group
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
                let to = to.copied().unwrap_or(at);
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

        // A current report can lead past the frontier to a capital
        // outside explored terrain. Once we see its seat use normal siege.
        if strong && !fighting && let Some((player,to,_))=v.eco.state.spies.kings.iter()
            .find(|(p,_,_)|Some(*p)==host.victim && self.crowns.contains_key(p))
            && !near(*to,at,14)
            && !self.known.values().any(|k|k.owner==*player && k.royal)
            && v.w.visibility(*to)!=Visibility::Visible {
            let aim=toward(at,*to,(gap(at,*to) as i32).min(37));
            let to=self.standable(v,aim);
            self.march(o,now,&group,to,4,true);
            return;
        }
        // --- The next building.
        let last = host.target;
        let breach=engines.len()>=2 || self.war.ramless || striking>=62. ||
            !engines.is_empty() && striking>=27. || striking>39. && now>host.since+63;
        host.target = self.choose(host, at, breach, strong);
        let Some((id, k)) = host.target.and_then(|id| self.known.get(&id).map(|k| (id, *k))) else {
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
        if shown && seat && strong && distance <= 26 {
            host.mood = "breaching";
            let limit = if fighting && !k.weak && clash.len()*3>=hewers { 0 }
                else if fighting && !k.royal { hewers / 5 } else { hewers / 2 };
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
                self.march(o,now,&group,to,3,true);
            }
            return;
        }
        if shown && near(k.at(), at, 20) {
            host.mood = "siege";
            // Before a fort the men follow the rams, unless one blow is enough.
            let storm = fort(k.kind) && !k.weak && !engines.is_empty();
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
            // A crippled seat changes hands at the first blow: a few run for it even in a fight.
            if k.weak && fighting {
                let mut runners: Vec<&Unit> = group
                    .iter()
                    .filter(|u| {
                        !self.of(u.kind()).siege
                            && u.state.attack_target != Some(id)
                            && near(u.tile(), k.at(), 14)
                    })
                    .copied()
                    .collect();
                runners.sort_by_key(|u| (distance_squared(u.tile(), k.at()), u.id()));
                for u in runners.into_iter().take(5) {
                    if self.fresh(u, k.at(), now, 6) {
                        hands.push(u.id());
                    }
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
        if late.len() * 3 > men.len() && now >= host.hurry {
            if host.waiting == 0 {
                host.waiting = now;
            }
            if now < host.waiting + if hewers >= 55 { 10 } else { 27 } {
                return;
            }
            host.hurry = now + 120;
        }
        host.waiting = 0;
        // In legs, so that the swords do not leave the rams behind. A leg stands until it is
        // walked: with a new goal in every decision the ranks formed up again and again.
        let ahead = if hewers < 55 { mean(engines.iter().copied()).unwrap_or(at) } else { at };
        if let Some((leg, for_whom, since)) = host.leg
            && for_whom == id
            && now < since + 50
            && !near(ahead, leg, 8)
        {
            self.march(o, now, &group, leg, if distance < 30 { 2 } else { 5 }, true);
            return;
        }
        let leg = if gap(at, k.at()) > 36.0 {
            toward(ahead, k.at(), if hewers >= 55 { 46 } else { 26 })
        } else {
            let off = if k.weak {
                4
            } else if seat && strong {
                2
            } else if fort(k.kind) {
                13
            } else {
                4
            };
            toward(k.at(), at, off)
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
            if v.now>host.since+105 {
                if let Some(old)=host.victim {
                    self.war.feared.insert(old,v.now+230);
                    if let Some(other)=self.next_victim(v,at,&[old]).filter(|p|*p!=old) {
                        host.victim=Some(other);
                        host.target=None;
                        host.since=v.now;
                        host.heart=v.now;
                        return;
                    }
                }
                // A tiny remnant at the gates needs a fresh column.
                if group.len()<17 && host.men.len()<23 {
                    host.men.clear();
                    self.war.pause=v.now+24;
                    let to=self.standable(v,v.hold(at));
                    self.march(o,v.now,group,to,5,false);
                    return;
                }
            }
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
            if near(u.tile(), to, slack) || (u.state.attack_target.is_some() &&
                (fight || !self.of(u.kind()).siege && !self.of(u.kind()).rider && !self.of(u.kind()).ranged)) {
                continue;
            }
            let wait = if u.idle() || !u.state.moving { 4 } else { 34 };
            let told = self.war.sent.get(&u.id());
            if told.is_some_and(|(goal, at)| near(*goal, to, 5) && now < at + wait && !self.banned(GOAL,key(*goal))) {
                continue;
            }
            let siege = self.of(u.kind()).siege;
            let cell = (siege, u.tile().x.div_euclid(32), u.tile().y.div_euclid(32));
            parties.entry(cell).or_default().push(u.id());
        }
        let mut parties: Vec<_> = parties.into_iter().collect();
        parties.sort_by_key(|(_, ids)| std::cmp::Reverse(ids.len()));
        // Restrict the formation radius. Large boxes can fail to form
        // among buildings and their leading ranks overshoot the goal.
        let mut remaining = 10;
        for ((siege, _, _), ids) in parties {
            for part in ids.chunks(if slack<=3 {32} else {52}) {
                if remaining == 0 || o.sent >= 90 { return; }
                remaining -= 1;
                for id in part {
                    self.war.sent.insert(*id, (to, now));
                }
                let order = Order::FormationMove {
                    units: part.to_vec(),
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
                .filter(|u| !self.of(u.kind()).siege && !self.war.eyes.contains_key(&u.id()) &&
                    !self.war.wing.men.contains(&u.id()) && !self.war.household.contains(&u.id())
                    && u.state.attack_target.is_none())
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
        if !self.due("look", v.now, 4) {
            return;
        }
        self.war.looks += 1;
        let n = self.war.looks;
        let fields: Vec<TileCoord> = self
            .war
            .hosts
            .iter()
            .filter_map(|h| h.at)
            .chain(self.war.wing.location)
            .chain(self.grab.treks.iter().map(|t| t.at))
            .collect();
        let eyes: Vec<TileCoord> =
            self.war.eyes.keys().filter_map(|id| v.w.unit(*id)).map(|u| u.tile()).collect();
        // The King's seat is watched all the time, and closely while somebody strikes at it.
        let watch = self.court.seat.filter(|_| if self.court.falling { n % 2 == 1 } else { n % 5 == 2 });
        let tile = if let Some(seat) = watch.filter(|_| v.castle()) {
            seat
        } else if let Some(breach)=self.war.breach.filter(|_|n%3!=1) {
            breach
        } else if n % 3 == 0 || (hit && n % 2 == 0) {
            v.towns.get(n / 3 % v.towns.len().max(1)).copied().unwrap_or(v.home)
        } else if !eyes.is_empty() && (fields.is_empty() || n % 4 == 1) {
            eyes[n / 4 % eyes.len()]
        } else if !fields.is_empty() {
            fields[n / 2 % fields.len()]
        } else if hit || v.now < 60 {
            v.home
        } else {
            self.war.spy.and_then(|id| v.w.unit(id)).map_or(v.home, |u| u.tile())
        };
        o.orders.focus_view(Some(tile));
    }
}

impl Ai {
    /// A small independent party visits exposed economic sites. Keep its
    /// size proportional to the free guard. Stop the raid if we lose sight
    /// of the workers, meet a real army or need to defend a town.
    fn outliers(&mut self, v:&View<'_>,o:&mut Out<'_>,guard:&mut Vec<&Unit>) {
        if !v.castle() {return;}
        let now=v.now;
        let mut wing=std::mem::take(&mut self.war.wing);
        wing.visited.retain(|p|p.1>now);
        let danger=self.war.danger;
        let recall=danger>4. && danger>guard.len() as f64*0.19 || self.court.falling;
        if wing.mark.is_none() && !recall && now>=wing.release && guard.len()>=13
            && !self.war.prey.is_empty() && self.due("detach",now,18) {
            let forts:Vec<_>=self.known.values().filter(|k|fort(k.kind)).map(Known::at).collect();
            // Quantise observations before scoring. A group of workers
            // matters more than a stray on the way back from scouting.
            let mut cells=BTreeMap::new();
            for &(owner,t,time) in self.war.prey.values() {
                if time+106<now {continue;}
                let entry=cells.entry((owner,t.x/8,t.y/8)).or_insert((0,t,time));
                entry.0+=1;
                if time>=entry.2 {entry.1=t;entry.2=time;}
            }
            let mut choices=Vec::new();
            for ((owner,_,_),(count,t,time)) in cells {
                let base=v.hold(t);
                if count<2 || !near(t,base,92) || near(t,base,17)
                    || self.war.feared.contains_key(&owner) || wing.visited.iter().any(|e|near(e.0,t,16))
                    || self.conquered.contains(&owner) || forts.iter().any(|f|near(*f,t,13)) {continue;}
                let protected=v.foes.iter().filter(|e|near(e.tile(),t,21) && self.armed(v,e)).take(4).count();
                if protected>=3 {continue;}
                let depot=self.known.values().any(|k|k.owner==owner &&
                    matches!(k.kind,B::MiningCamp|B::LumberCamp|B::Mill) && near(k.at(),t,9));
                if !depot && count<3 && now>time+14 {continue;}
                let d=gap(t,base) as i32;
                let score=d+(now-time) as i32/4-8*count.min(6)+14*protected as i32-17*depot as i32;
                choices.push((score,owner,t));
            }
            choices.sort_unstable();
            for (_,owner,t) in choices.into_iter().take(4) {
                let mut pool:Vec<_>=guard.iter().filter_map(|u|{
                    let tr=self.of(u.kind());
                    if tr.siege || tr.ranged || tr.spear || u.health()<0.67 ||
                        u.state.attack_target.is_some() || !near(u.tile(),t,if tr.rider {104} else {72}) {
                        return None;
                    }
                    Some((!tr.rider,distance_squared(u.tile(),t),u.id(),u.tile()))
                }).collect();
                if pool.len()<3 {continue;}
                pool.sort_unstable();
                let from=pool[0].3;
                let size=if pool.iter().take_while(|x|!x.0).count()>=3 {5} else {7};
                let want=(guard.len()/5).clamp(3,size);
                let mut crew=BTreeSet::new();
                for &(_,_,id,pos) in &pool {
                    if near(pos,from,24) {crew.insert(id);}
                    if crew.len()>=want {break;}
                }
                if crew.len()<3 || !v.reach(from,t) || self.exposure(v,from,t)>40 {continue;}
                wing.mark=Some((owner,t));
                wing.recall=now+145;
                wing.men=crew;
                wing.visited.push((t,now+290));
                break;
            }
        }
        if let Some((owner,to))=wing.mark {
            let group:Vec<_>=guard.iter().copied().filter(|u|wing.men.contains(&u.id())).collect();
            let at=mean(group.iter().copied()).unwrap_or(to);
            wing.location=Some(at);
            let trouble=self.worth(v.foes.iter().filter(|e|self.armed(v,e) && near(e.tile(),at,13)));
            let cover=self.worth(group.iter().copied());
            let mut people:Vec<_>=v.opponents(at,16).filter(|u|u.owner()==owner
                && matches!(u.kind(),U::Monk|U::Villager|U::King) && !self.covered(u.tile(),10)).collect();
            people.sort_unstable_by_key(|u|(u.kind()!=U::King,u.kind()==U::Villager,
                distance_squared(at,u.tile())+i64::from(u.state.hp/3),u.id()));
            if recall || now>=wing.recall || group.len()<2 || trouble>cover*0.74 ||
                self.covered(at,10) || self.covered(to,11) || people.is_empty() && near(at,to,7) {
                wing.mark=None;
                wing.men.clear();
                wing.location=None;
                wing.release=now+29;
                if !recall && !group.is_empty() {
                    let post=self.standable(v,v.hold(at));
                    for u in group.iter().take(7) {
                        self.send(o,Order::Move{unit:u.id(),to:post},"raid return",GOAL,key(post));
                        self.war.sent.insert(u.id(),(post,now));
                    }
                }
            } else {
                guard.retain(|u|!wing.men.contains(&u.id()));
                if people.is_empty() {
                    let goal=self.standable(v,to);
                    self.march(o,now,&group,goal,2,true);
                } else {
                    let mut orders:BTreeMap<EntityId,Vec<_>>=BTreeMap::new();
                    for (i,u) in group.iter().enumerate() {
                        let target=people[(i/3).min(people.len()-1)];
                        if u.state.attack_target==Some(target.id()) {continue;}
                        if self.fresh(u,target.tile(),now,4) {
                            orders.entry(target.id()).or_default().push(u.id());
                        }
                    }
                    for (target,units) in orders {
                        self.send(o,Order::AttackSelection{units,target},"raid",NONE,0);
                    }
                }
            }
        }
        self.war.wing=wing;
    }
}
