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

/// No war of attrition. In a game of many a fair trade of men for men feeds all the others: at the
/// end a realm is weighed by the men who still live. So a host leaves only with a clear
/// superiority, against somebody near, and no small company walks after it.
pub const CALM: bool = true;
/// How far from the camp a victim may live.
const MARCH: f64 = 130.0;

/// What a middling realm has under arms by then, in swords, read off thirty games of twenty.
pub fn usual(now: u64) -> f64 {
	const KNOWN: [(f64, f64); 9] = [
		(20.0, 6.0),
		(30.0, 13.0),
		(40.0, 40.0),
		(50.0, 76.0),
		(60.0, 130.0),
		(70.0, 288.0),
		(80.0, 440.0),
		(90.0, 560.0),
		// Armies stand still from then on: the forests are gone, and with them the fields.
		(150.0, 600.0),
	];
	let minute = now as f64 / 60.0;
	let next = KNOWN.iter().position(|k| k.0 > minute);
	match next {
		Some(0) => KNOWN[0].1,
		None => KNOWN[KNOWN.len() - 1].1,
		Some(i) => {
			let (a, b) = (KNOWN[i - 1], KNOWN[i]);
			a.1 + (b.1 - a.1) * (minute - a.0) / (b.0 - a.0)
		}
	}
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

/// From that many swords on a raid is an army, and no handful of men runs at it.
const ARMY: f64 = 22.0;

/// How an army on our land is met: where everybody gathers, since when, since when they strike, and
/// when it was last seen.
#[derive(Clone, Copy)]
struct Rally {
    at: TileCoord,
    since: u64,
    charge: u64,
    last: u64,
}

/// An enemy soldier seen lately.
struct Foe {
    owner: PlayerId,
    at: u64,
    worth: f64,
    rider: bool,
    tile: TileCoord,
}

#[derive(Default)]
pub struct War {
    hosts: [Host; HOSTS],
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
    rally: Option<Rally>,
    /// An army on our land: where, and how much strength is missing against it.
    pub short: Option<(TileCoord, f64)>,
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
        self.hosts.iter().filter_map(|h| h.victim).collect()
    }
    /// Peace: nobody marches at a friend.
    pub fn forgive(&mut self, friend: PlayerId) {
        for h in &mut self.hosts {
            if h.victim == Some(friend) {
                h.victim = None;
                h.target = None;
            }
        }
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
    /// A raid on one of our towns: where, and how strong.
    pub fn raid(&self, now: u64) -> Option<(TileCoord, f64)> {
        self.alarm.filter(|a| now < a.2 + 14).map(|a| (a.1, self.danger.max(a.0)))
    }
    /// Where our hosts stand, and how many men are with them.
    pub fn camps(&self) -> Vec<(TileCoord, usize)> {
        self.hosts.iter().filter_map(|h| h.at.map(|at| (at, h.men.len()))).collect()
    }
    /// He was sent there by somebody else.
    pub fn note(&mut self, id: EntityId, to: TileCoord, now: u64) {
        self.sent.insert(id, (to, now));
    }
    /// Whether a man belongs to a host, to the King's guard or to the eyes.
    pub fn engaged(&self, id: EntityId) -> bool {
        self.household.contains(&id)
            || self.eyes.contains_key(&id)
            || self.hosts.iter().any(|h| h.men.contains(&id))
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
    fn massed(&self, at: TileCoord, now: u64, forts: &[TileCoord]) -> f64 {
        self.foes
            .values()
            .filter(|f| now < f.at + 16 && near(f.tile, at, 32))
            // An army at home beside its own walls is no part of a raid.
            .filter(|f| near(f.tile, at, 12) || !forts.iter().any(|k| near(*k, f.tile, 10)))
            .map(|f| f.worth)
            .sum()
    }
    pub fn strength(&self, owner: Option<PlayerId>) -> f64 {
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
pub fn soldier(kind: U) -> bool {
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
        let quota = (alive.len().saturating_sub(54) / 5).min(540);
        if quota == 0 && count < 10 {
            self.war.household.clear();
            return;
        }
        let hot = count >= 10;
        if self.due("guard", v.now, if hot { 4 } else { 14 }) {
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
        let slack = if clash { 2 } else { 9 };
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
                let foe = Foe { owner: e.owner(), at: now, worth: t.worth, rider: t.rider, tile: e.tile() };
                self.war.foes.insert(e.id(), foe);
            }
        }
        self.war.foes.retain(|_, f| now < f.at + if f.rider { 400 } else { 240 });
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
        let guests = &self.guests;
        self.war.sent.retain(|id, _| {
            alive.contains_key(id) || Some(*id) == spy || guests.holds(id)
        });
        self.war.eyes.retain(|id, _| alive.contains_key(id));
        let mut away: BTreeSet<EntityId> = self.war.eyes.keys().copied().collect();
        for h in &mut self.war.hosts {
            h.men.retain(|id| alive.contains_key(id));
            away.extend(h.men.iter().copied());
        }
        self.household(v, o, &alive, &mut away);
        let mut guard: Vec<&Unit> = v.men.iter().filter(|u| !away.contains(&u.id())).collect();
        if v.split {
            // Whoever lives beyond the water guards the towns there.
            guard.retain(|u| v.reach(u.tile(), v.home));
        }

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
                near(e.tile(), v.home, 28) || holdings.iter().any(|t| near(e.tile(), *t, 12))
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
        let court = self.court.seat;
        let weight = |raid: &(f64, TileCoord, i64)| {
            raid.0 * if court.is_some_and(|c| near(c, raid.1, 24)) { 2.0 } else { 1.0 }
        };
        if let Some((worth, at, _)) = raids.values().max_by(|a, b| weight(a).total_cmp(&weight(b)))
        {
            self.war.alarm = Some((*worth, *at, now));
        }
        let alarm = self.war.alarm.filter(|a| now < a.2 + 14);
        // A raid is as strong as everybody seen near it a moment ago: the head of a column in
        // sight and its tail in the fog are one army.
        self.war.danger = alarm.map_or(0.0, |a| a.0.max(self.war.massed(a.1, now, &forts)));
        let danger = self.war.danger;
        let mut ours = self.worth(guard.iter().copied());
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
        // A second raid elsewhere is met by those who are nearer to it than to the first.
        if let Some((_, main, _)) = alarm
            && guard.len() >= 24
        {
            let mut others: Vec<(f64, TileCoord)> = raids
                .values()
                .filter(|r| r.0 >= 1.5 && !near(r.1, main, 45))
                .map(|r| (r.0, r.1))
                .collect();
            others.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
            for (seen, at) in others.into_iter().take(3) {
                let force = seen.max(self.war.massed(at, now, &forts));
                let mut list: Vec<(i64, EntityId, f64)> = guard
                    .iter()
                    .filter(|u| {
                        !self.of(u.kind()).siege
                            && near(u.tile(), at, 130)
                            && distance_squared(u.tile(), at) < distance_squared(u.tile(), main)
                    })
                    .map(|u| (distance_squared(u.tile(), at), u.id(), self.worth([*u])))
                    .collect();
                list.sort_by_key(|x| (x.0, x.1));
                let mut sum = 0.0;
                let mut team: BTreeSet<EntityId> = BTreeSet::new();
                for (_, id, worth) in list {
                    if sum > force * 1.7 + 3.0 {
                        break;
                    }
                    sum += worth;
                    team.insert(id);
                }
                // Too few alone: they stay with the others.
                if sum < force * 0.8 {
                    continue;
                }
                let men: Vec<&Unit> =
                    guard.iter().filter(|u| team.contains(&u.id())).copied().collect();
                guard.retain(|u| !team.contains(&u.id()));
                ours -= sum;
                let to = self.standable(v, at);
                self.march(o, now, &men, to, 2, true);
            }
        }
        // Whoever is still on his way home does not fight yet.
        let present = alarm.map_or(ours, |(_, raid, _)| {
            let yard = v.hold(raid);
            let here =
                guard.iter().filter(|u| near(u.tile(), raid, 30) || near(u.tile(), yard, 30));
            // The arrows of the town fight with us.
            self.worth(here.copied()) + if near(yard, raid, 14) { 5.0 } else { 0.0 }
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
        // Once they have begun they stay together until most of his army is gone.
        let army = danger >= if self.war.rally.is_some() { ARMY * 0.4 } else { ARMY };
        if let Some(at) = raid
            && army
            && self.gather(v, o, &steady, at, danger)
        {
            // One body, with one order for all.
        } else if raid.is_none() && self.war.rally.is_some_and(|r| now < r.last + 30) {
            // He is only out of our sight. They wait where they are.
        } else {
            (self.war.rally, self.war.short) = (None, None);
            if let Some(at) = raid
                && !engaged && (outdone || hidden > 0.0 && !sally)
            {
                self.withdraw(v, o, &steady, at);
            } else {
                self.defend(v, o, &steady, raid, all, danger);
            }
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

    /// An army is met by one body. Men from five towns who each run straight at it arrive by dozens:
    /// on the Nile 55 of them fell within half a minute for twelve of 84, though 126 were near. So
    /// all who can be there soon gather out of his sight first, in the town that is nearest to most
    /// of them, and strike together as soon as they are more than he is, or nobody else is to come.
    /// The answer is `false` where there is no such town.
    fn gather(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        guard: &[&Unit],
        raid: TileCoord,
        danger: f64,
    ) -> bool {
        let now = v.now;
        let pool: Vec<&Unit> = guard
            .iter()
            .filter(|u| !self.of(u.kind()).siege && near(u.tile(), raid, 130))
            .copied()
            .collect();
        if pool.is_empty() {
            return false;
        }
        let foes: Vec<TileCoord> = v
            .foes
            .iter()
            .filter(|e| self.armed(v, e) && near(e.tile(), raid, 130))
            .map(Unit::tile)
            .collect();
        let seen = |t: TileCoord, r: i32| foes.iter().any(|f| near(*f, t, r));
        let total = self.worth(pool.iter().copied());
        let fresh = Rally { at: raid, since: now, charge: 0, last: now };
        let mut plan = self.war.rally.unwrap_or(fresh);
        plan.last = now;
        self.war.short = Some((raid, danger * 1.3 - total));
        if plan.charge > 0 {
            let at_it = self.worth(pool.iter().copied().filter(|u| near(u.tile(), raid, 20)));
            let road = 20 + (gap(plan.at, raid) * 1.3) as u64;
            if now < plan.charge + road || at_it > danger * 0.5 {
                let rest: Vec<&Unit> =
                    pool.iter().filter(|u| u.state.attack_target.is_none()).copied().collect();
                self.march(o, now, &rest, raid, 2, true);
                self.war.rally = Some(plan);
                return true;
            }
            eprintln!(
                "{now}s the blow at {raid:?} is broken, {at_it:.0} of {total:.0} against {danger:.0}"
            );
            plan = fresh;
        }
        // A place in one of our towns where he does not see them yet.
        let bad = |t: TileCoord| near(t, raid, 22) || seen(t, 16);
        let here =
            |at: TileCoord| self.worth(pool.iter().copied().filter(|u| near(u.tile(), at, 14)));
        let met = plan.at != raid && seen(plan.at, 16) && here(plan.at) >= danger * 0.85;
        if bad(plan.at) && !met {
            let some: Vec<TileCoord> =
                pool.iter().step_by((pool.len() / 24).max(1)).map(|u| u.tile()).collect();
            let spot = v
                .towns
                .iter()
                .copied()
                .filter(|t| !bad(*t) && near(*t, raid, 110) && v.reach(*t, pool[0].tile()))
                .min_by_key(|t| {
                    let walk: f64 = some.iter().map(|u| gap(*u, *t)).sum();
                    ((walk / some.len() as f64 + 0.4 * gap(*t, raid)) as i64, *t)
                });
            let Some(spot) = spot else {
                self.war.rally = None;
                return false;
            };
            plan.at = spot;
        }
        let ready = here(plan.at);
        let waited = now - plan.since;
        // With the King's house the whole realm is at stake.
        let royal = self.court.seat.is_some_and(|c| near(c, raid, 26));
        let go = met
            || ready >= danger * 1.3
            || ready >= total * 0.85 && total >= danger * if royal { 0.7 } else { 0.95 }
            || waited > 70 && ready >= danger * 1.05;
        // Whoever has him at his throat stays: a man who turns his back is cut down.
        let free: Vec<&Unit> = pool.iter().filter(|u| !seen(u.tile(), 3)).copied().collect();
        if go {
            eprintln!(
                "{now}s {ready:.0} of {total:.0} strike together at {raid:?} against {danger:.0} after {waited} s"
            );
            plan.charge = now;
            self.march(o, now, &free, raid, 2, true);
        } else {
            if self.due("gathering", now, 20) {
                eprintln!(
                    "{now}s {ready:.0} of {total:.0} gather at {:?} against {danger:.0} at {raid:?}",
                    plan.at
                );
            }
            let to = self.standable(v, toward(plan.at, raid, 3));
            self.march(o, now, &free, to, 9, false);
        }
        self.war.rally = Some(plan);
        true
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
        let sent = if near(raid, base, 24) {
            self.silence(o, guard, &v.foes, raid, 14)
        } else {
            BTreeSet::new()
        };
        let guard: Vec<&Unit> = guard.iter().filter(|u| !sent.contains(&u.id())).copied().collect();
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
            // A colony beyond the neighbours defends itself; the King's house is everybody's.
            let royal = self.court.seat.is_some_and(|c| near(c, raid, 60));
            let troops:Vec<_>=guard.iter().copied().filter(|u| {
                !self.of(u.kind()).siege && u.state.attack_target.is_none()
                    && (guard.len()<90 || near(u.tile(),raid,60) || danger>40.0 || royal)
                    && (near(u.tile(), raid, 170) || royal)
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

	/// Whether that much force suffices for a war against him: more than a middling realm has under
	/// arms, and nearly twice what we saw of his.
	pub fn outmatches(&self, now: u64, force: f64, victim: Option<PlayerId>) -> bool {
		let seen = victim.map_or(0.0, |p| self.war.strength(Some(p)));
		!CALM || force > usual(now).max(seen * 1.8)
	}

    /// Decides who leaves.
    fn muster(&mut self, v: &View<'_>, guard: &[&Unit], alive: &BTreeMap<EntityId, &Unit>) {
        // A war that cannot be won before the end only costs men.
        if super::town::closing(v.now, 14) {
            return;
        }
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
                if v.w.map_size().0 <= 176 { 34.0 }
                else if v.age==Age::Castle && v.count>=75 {73.0}
                else {46.0}
            }
                       else { 33.0 + 8.0 * f64::from(self.war.launches.min(7)) };
            let ready = rams >= 2 || self.war.ramless || force > need * 1.8;
            // Do not let a mostly defensive force walk off just as the
            // enemy fields two-handed swords.
            if v.age==Age::Castle && total > 35 && force < 70.0
                && v.w.map_size().0>176 && v.now<2800 { return; }
            // The company of the next visit is not taken away for a war.
            let claim = self.guests.claim;
            if force > need && ready && (claim == 0 || present.len() >= claim + 30) {
                let victim = self.next_victim(v, camp, &[]);
                if CALM && (victim.is_none() || !self.outmatches(v.now, force * 0.8, victim)) {
                    return;
                }
                let foe = victim.map_or(0.0, |p| self.war.strength(Some(p)));
                if force > 340.0 || force * 0.75 > 1.4 * foe {
                    let stay = if total < 46 { 5 } else { (present.len() / 5).clamp(7, 50) };
                    let stay = stay.max(claim);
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
            && self.outmatches(v.now, force * 0.75, Some(victim))
        {
            let stay = (present.len() / 4).clamp(10, 60).max(self.guests.claim);
            self.launch(v, free, &present[stay.min(present.len())..], Some(victim));
            return;
        }
        // Every full company follows the host that needs it most. Half of a small army stays.
        // Open a second front even without siege. A single column of
        // thousands spends too much of its march waiting for its own tail.
        let stay = (total / 4).clamp(12, 80).max(self.guests.claim);
        if let Some(i) = free
            && present.len() >= stay + 90
            && marching.iter().all(|j| self.war.hosts[*j].men.len() >= 170)
        {
            let victim = self.next_victim(v, camp, &taken);
            if !CALM || victim.is_some() && self.outmatches(v.now, force * 0.75, victim) {
                self.launch(v, i, &present[stay..], victim);
                return;
            }
        }
        // A trickle of small companies only feeds the enemy.
        let company = if CALM { 60 } else if rams >= 2 { 14 } else { 22 };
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
        // Nobody crosses half the land for a war.
        let reach = if CALM { MARCH } else { f64::INFINITY };
        for (id, k) in &self.known {
            if trains(k.kind) && !self.banned(FOE, u64::from(id.0)) && gap(k.at(), from) < reach {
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
                // A host in the field is not a fifth weaker by those who stay on guard.
                let force = self.worth(men.iter().copied());
                let next = self
                    .next_victim(v, middle, others)
                    .filter(|p| self.outmatches(now, force * 1.15, Some(*p)));
                if CALM && next.is_none() {
                    // Home, and into the next company.
                    let to = self.standable(v, self.war.post(v, middle));
                    for u in men {
                        self.war.sent.remove(&u.id());
                    }
                    self.march(o, now, men, to, 5, false);
                    host.victim = None;
                    host.men.clear();
                    host.at = None;
                    return;
                }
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
        let contact = group
            .iter()
            .filter(|u| {
                u.state.attack_target.and_then(|id| v.w.unit(id)).is_some_and(|e| {
                    e.is_military() && near(u.tile(), e.tile(), 6)
                })
            })
            .take(3)
            .count();
        let locked = CALM && (contact >= 2 || close.iter().any(|e| near(e.tile(), at, 6)));
        // An even fight is lost against those who do not fight at all.
        let odds = if CALM { 1.15 } else { 0.88 };
        if !locked && (men.len() < 7 || (theirs > 6.0 && whole < theirs * odds)) {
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
        // The King himself, as soon as nobody can bar the way: with him falls the whole realm, its
        // people alive. Who burns down the outlying towns first takes over a desert.
        if CALM
            && theirs * 3.0 < whole
            && let Some(who) = host.victim
            && self.due("royal march", now, 4)
        {
            let party = self.royal_march(v, who, at, &group);
            if !party.is_empty() {
                host.men.retain(|id| !party.contains(id));
                host.leg = None;
                return;
            }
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
        let fighting = clash.len() >= 3 && clash.iter().any(|e| near(e.tile(),at,20));
        // Their Monks first: each of them turns a man of ours every minute.
        let sent = if group.len() >= 12 {
            self.silence(o, &group, &v.foes, at, spread + 2)
        } else {
            BTreeSet::new()
        };
        let group: Vec<&Unit> = group.into_iter().filter(|u| !sent.contains(&u.id())).collect();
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

        // --- The next building.
        let last = host.target;
        host.target = self.choose(host, at, engines.len() >= 2 || self.war.ramless, strong);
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
            let limit = if fighting && !k.royal { hewers / 4 } else { hewers / 2 };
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
    pub fn march(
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
        parties.sort_by_key(|(_, ids)| std::cmp::Reverse(ids.len()));
        // Restrict the formation radius. Large boxes can fail to form
        // among buildings and their leading ranks overshoot the goal.
        let mut remaining = 10;
        for ((siege, _, _), ids) in parties {
            for part in ids.chunks(64) {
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
            && !self.guests.rides(spy.id())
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
            .chain(self.grab.treks.iter().map(|t| t.at))
            .collect();
        let eyes: Vec<TileCoord> =
            self.war.eyes.keys().filter_map(|id| v.w.unit(*id)).map(|u| u.tile()).collect();
        // The King's seat is watched all the time, and closely while somebody strikes at it.
        let watch = self.court.seat.filter(|_| if self.court.falling { n % 2 == 1 } else { n % 5 == 2 });
        let tile = if let Some(seat) = watch.filter(|_| v.castle()) {
            seat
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
