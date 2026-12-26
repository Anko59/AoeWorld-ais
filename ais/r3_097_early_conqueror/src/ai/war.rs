use super::{Ai, Ask, Known, Turn, dangerous, gap, near, toward};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Event, Formation, Order, TileCoord, Unit, UnitKind as U,
    UnitTask, Visibility, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy)]
pub struct Profile {
    pub line: U,
    pub ranged: bool,
    pub siege: bool,
    pub rider: bool,
    naval: bool,
    power: f64,
}

#[derive(Clone, Copy)]
struct Contact {
    owner: u64,
    kind: U,
    tile: TileCoord,
    seen: u64,
    power: f64,
}

#[derive(Clone, Copy)]
struct Loss {
    owner: u64,
    tile: TileCoord,
    at: u64,
    value: f64,
}

struct Raid {
    owner: u64,
    at: TileCoord,
    last: u64,
    peak: f64,
    losses: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Opening {
    Counter,
    Collapse,
    Superior,
}

struct Campaign {
    owner: u64,
    goal: TileCoord,
    target: Option<EntityId>,
    best: f64,
    progress: u64,
    landing: Option<TileCoord>,
    waypoint: Option<TileCoord>,
    // Move the camp only when the army is ready to advance from it.
    stage: Option<(TileCoord, u64)>,
    sweeping: Option<u64>,
    trail: Vec<TileCoord>,
    breached: Option<EntityId>,
    rally: Option<(TileCoord, u64)>,
    reformed: bool,
}

#[derive(Clone, Copy)]
struct MoveOrder {
    goal: TileCoord,
    at: u64,
    target: Option<EntityId>,
    attack_move: bool,
}

#[derive(Default)]
pub struct War {
    contacts: BTreeMap<EntityId, Contact>,
    deaths: VecDeque<Loss>,
    seen_dead: BTreeMap<EntityId, u64>,
    profiles: BTreeMap<U, Profile>,
    trainer: BTreeMap<B, bool>,
    blocked: BTreeMap<u64, u64>,
    resistance: BTreeMap<u64, (f64, u64)>,
    orders: BTreeMap<EntityId, MoveOrder>,
    scouts: BTreeSet<EntityId>,
    scout_goals: BTreeMap<EntityId, (TileCoord, u64)>,
    surveyed: BTreeMap<TileCoord, u64>,
    reserve: BTreeSet<EntityId>,
    taking_cover: BTreeMap<EntityId, u64>,
    raid: Option<Raid>,
    counter: Option<(u64, u64)>,
    campaign: Option<Campaign>,
    alarm: Option<(TileCoord, u64)>,
    cleared: BTreeSet<u64>,

    camera: Option<TileCoord>,
    look: usize,
    circle: usize,
    launches: u32,
    pub no_auto: bool,
}

impl War {
    pub fn front(&self) -> Option<TileCoord> { self.campaign.as_ref().map(|c| c.goal) }
    pub fn describe(&self) -> String {
        format!("sorties {} scouts {} mission {:?}", self.launches, self.scouts.len(),
            self.campaign.as_ref().map(|c| (c.owner, c.goal)))
    }

    fn trains(&mut self, kind: B) -> bool {
        *self.trainer.entry(kind).or_insert_with(|| !rules::trainable(kind).is_empty())
    }
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

// Pick a real soldier inside the nearest substantial concentration. This keeps
// the camera, resistance calculation and reinforcement orders on the same fight,
// even with fast outriders ahead and new levies a hundred tiles behind.
fn front_point(army: &[Unit], goal: TileCoord) -> TileCoord {
    if army.is_empty() { return goal; }
    let mut groups = BTreeMap::<(i32,i32), (usize,TileCoord)>::new();
    for u in army {
        let t = u.tile();
        let k = (t.x.div_euclid(12), t.y.div_euclid(12));
        groups.entry(k).or_insert((0, t)).0 += 1;
    }
    let quorum = (army.len() / 4).clamp(4, 90);
    let mut best = (i64::MAX, goal);
    for (&(x,y), &(_,at)) in &groups {
        let mut size = 0;
        for i in x-1..=x+1 {
            for j in y-1..=y+1 {
                size += groups.get(&(i,j)).map_or(0, |g| g.0);
            }
        }
        let lack = quorum.saturating_sub(size) * 90 / quorum;
        let key = gap(at, goal) as i64 + lack as i64;
        best = best.min((key,at));
    }
    best.1
}

impl Ai {
    pub fn profile(&mut self, kind: U) -> Profile {
        *self.war.profiles.entry(kind).or_insert_with(|| {
            let p = rules::unit_profile(kind);
            let cost = rules::unit_cost(kind);
            let price = cost.food + cost.wood + cost.gold;
            let rider = rules::unit_counter_bonus(U::Spearman, kind) > 5;
            let edge = if p.siege { 0.28 } else if rider && price > 90 { 1.65 } else { 1.0 };
            let power = if price == 0 { 1.2 } else { f64::from(price) * edge / 70.0 };
            Profile { line: p.line, ranged: p.range >= 3, siege: p.siege, rider, naval: p.naval, power }
        })
    }

    fn unit_power(&mut self, u: &Unit) -> f64 {
        self.profile(u.kind()).power * (0.25 + 0.75 * f64::from(u.health()))
    }

    fn power(&mut self, units: &[Unit]) -> f64 {
        units.iter().map(|u| self.unit_power(u)).sum()
    }

    pub fn foes_seen(&mut self) -> (usize, usize, usize) {
        let kinds: Vec<U> = self.war.contacts.values().filter(|c| c.power > 0.0).map(|c| c.kind).collect();
        let mut totals = [0; 3];
        for kind in kinds {
            let p = self.profile(kind);
            if !p.siege && !p.naval {
                totals[if p.rider { 0 } else if p.ranged { 1 } else { 2 }] += 1;
            }
        }
        (totals[0], totals[1], totals[2])
    }

    pub fn foe_strength(&self, owner: Option<u64>) -> f64 {
        if let Some(owner) = owner {
            return self.war.contacts.values().filter(|c| c.owner == owner).map(|c| c.power).sum();
        }
        let mut totals = BTreeMap::new();
        for c in self.war.contacts.values().filter(|c| c.power > 0.0) {
            *totals.entry(c.owner).or_insert(0.0) += c.power;
        }
        totals.into_values().fold(0.0, f64::max)
    }

    pub fn quiet_ground(&self, turn: &Turn<'_>, at: TileCoord) -> bool {
        self.war.contacts.values().filter(|c| {
            c.power > 0.0 && c.seen + 35 * turn.hz >= turn.now && near(c.tile, at, 27)
        }).map(|c| c.power).sum::<f64>() < 6.0
    }

    pub fn watching(&self, at: TileCoord) -> bool {
        self.war.camera.is_none_or(|cam| near(cam, at, 48))
    }

    /// Record casualties separately from disappearing contacts. Moving the view must never
    /// make a rival look defeated. Record confirmed damage from a third realm even when our
    /// field army is present, and infer outside losses if nobody of ours could have struck.
    pub fn observe_battle(&mut self, turn: &Turn<'_>, events: &[Event]) {
        let w = turn.world;
        let mut own_positions = None;
        for event in events {
            match *event {
                Event::UnderAttack { tile, attacker, building, target } => {
                    let worker = w.unit(target).is_some_and(|u| u.kind() == U::Villager);
                    if (building || worker) && !attacker.is_some_and(|a| w.animals().iter().any(|e| e.id == a))
                        && w.my_buildings(Some(B::TownCenter)).iter().any(|b| near(b.center(), tile, 35)) {
                        self.war.alarm = Some((tile, turn.now + 12 * turn.hz));
                    }
                }
                Event::UnitDied { id, kind, owner, mine: false, tile } => {
                    self.war.contacts.remove(&id);
                    if self.war.seen_dead.insert(id, turn.now).is_some() { continue; }
                    let owner_id = self.owner_index(owner);
                    let value = if kind == U::Villager { 2.4 } else if kind == U::Scout {
                        0.0
                    } else { self.profile(kind).power.min(3.0) };
                    if let Some(raid) = &mut self.war.raid
                        && raid.owner == owner_id && near(raid.at, tile, 45) && kind != U::Villager
                    {
                        raid.losses += value;
                    }
                    if value == 0.0 { continue; }
                    let hitter = w.unit(id).and_then(|u| u.state.last_hit).and_then(|hit| {
                        if turn.now.saturating_sub(hit.tick.0) > 5 * turn.hz { return None; }
                        w.unit(hit.attacker).map(|u| u.owner())
                            .or_else(|| w.building(hit.attacker).map(|b| b.owner()))
                            .or_else(|| w.animals().iter().any(|a| a.id == hit.attacker).then_some(owner))
                    });
                    let outside = hitter.map_or_else(
                        || !own_positions.get_or_insert_with(|| {
                            w.my_units(None).iter().filter(|u| u.is_military()).map(Unit::tile)
                                .chain(w.my_buildings(None).iter().filter(|b| fort(b.kind())).map(|b| b.center()))
                                .collect::<Vec<_>>()
                        }).iter().any(|&at| near(at, tile, 13)),
                        |player| player != owner && Some(player) != w.me(),
                    );
                    if outside {
                        self.war.deaths.push_back(Loss { owner: owner_id, tile, at: turn.now, value });
                    }
                }
                Event::BuildingDestroyed { id, mine: false, .. } => {
                    if let Some(building) = self.known.get(&id).copied()
                        && self.war.trains(building.kind)
                        && self.war.campaign.as_ref().is_none_or(|c| c.owner != building.owner)
                    {
                        self.war.deaths.push_back(Loss {
                            owner: building.owner, tile: building.center(), at: turn.now,
                            value: if building.kind == B::TownCenter { 24.0 } else { 7.0 },
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn update_contacts(&mut self, turn: &Turn<'_>, enemies: &[Unit]) {
        for u in enemies {
            let power = if dangerous(turn.world, u) && !self.profile(u.kind()).naval {
                self.unit_power(u)
            } else if u.kind() == U::Villager { 0.0 } else { continue };
            let owner = self.owner_index(u.owner());
            self.war.contacts.insert(u.id(), Contact {
                owner, power, kind: u.kind(), tile: u.tile(), seen: turn.now,
            });
        }
        let keep = turn.now.saturating_sub(210 * turn.hz);
        self.war.contacts.retain(|_, c| c.seen >= keep);
        self.war.seen_dead.retain(|_, at| *at >= keep);
        self.war.orders.retain(|_, order| order.at >= keep);
        self.war.blocked.retain(|_, until| *until > turn.now);
        self.war.resistance.retain(|_, (_, until)| *until > turn.now);
        while self.war.deaths.front().is_some_and(|d| d.at + 150 * turn.hz < turn.now) {
            self.war.deaths.pop_front();
        }
    }

    fn learn_roster(&mut self, turn: &Turn<'_>, units: &[Unit]) {
        let Some(civ) = turn.world.civilisation() else { return };
        let mut kinds = BTreeSet::new();
        for u in units {
            if u.is_military() || u.kind() == U::Scout {
                kinds.insert(u.kind());
            }
        }
        for kind in kinds {
            let Some(actual) = civ.unit_profile(kind) else { continue };
            let mut profile = self.profile(kind);
            profile.line = actual.line;
            profile.ranged = actual.range >= 3;
            profile.naval = actual.naval;
            profile.siege = actual.siege
                || (actual.range <= 2 && civ.has_training(B::SiegeWorkshop, |trained| kind == trained));
            self.war.profiles.insert(kind, profile);
        }
    }

    fn observe_raid(&mut self, turn: &Turn<'_>, threats: &[Unit], home: TileCoord) {
        let mut bands = BTreeMap::<u64, (f64, TileCoord)>::new();
        for u in threats {
            let power = self.unit_power(u) + if self.profile(u.kind()).siege { 1.8 } else { 0.0 };
            let id = self.owner_index(u.owner());
            let band = bands.entry(id).or_insert((0.0, u.tile()));
            band.0 += power;
            if distance_squared(u.tile(), home) < distance_squared(band.1, home) {
                band.1 = u.tile();
            }
        }
        if let Some(raid) = &mut self.war.raid {
            let remaining = bands.get(&raid.owner).map_or(0.0, |b| b.0);
            let broken = raid.losses >= (raid.peak * 0.35).max(3.0)
                || (self.war.camera.is_none_or(|at| near(at, raid.at, 48))
                    && turn.world.visibility(raid.at) == Visibility::Visible
                    && turn.now >= raid.last + 7 * turn.hz);
            if broken && remaining <= (raid.peak * 0.34).max(2.0) {
                self.war.counter = Some((raid.owner, turn.now + 150 * turn.hz));
                self.war.blocked.remove(&raid.owner);
                self.war.raid = None;
                return;
            }
            if remaining >= 1.0 {
                raid.last = turn.now;
                raid.peak = raid.peak.max(remaining);
                raid.at = bands[&raid.owner].1;
            } else if turn.now > raid.last + 35 * turn.hz {
                self.war.raid = None;
            }
        }
        if self.war.raid.is_none()
            && let Some((owner, (peak, at))) = bands.into_iter().max_by(|a, b| a.1.0.total_cmp(&b.1.0))
            && peak >= 5.0
        {
            self.war.raid = Some(Raid { owner, at, peak, last: turn.now, losses: 0.0 });
        }
    }

    fn pick_opening(&mut self, turn: &Turn<'_>, home: TileCoord, army: &[Unit], age: Age)
        -> Option<(u64, TileCoord, Opening)>
    {
        if army.len() < 26 || age < Age::Castle { return None; }
        let rams = army.iter().filter(|u| self.profile(u.kind()).siege).count();
        let strength = self.power(army);
        let late = (turn.world.seconds().saturating_sub(2700) as f64 / 80.0).min(30.0);
        let mut anchors = BTreeMap::<u64, Known>::new();
        let structures: Vec<_> = self.known.iter().filter(|(id,_)| !self.bad_target(**id))
            .map(|(_,k)| *k).collect();
        for k in structures {
            if !self.war.trains(k.kind) { continue; }
            let key = |k: &Known| (k.kind != B::TownCenter, distance_squared(k.center(), home));
            let anchor = anchors.entry(k.owner).or_insert(k);
            if key(&k) < key(anchor) { *anchor = k; }
        }
        // A lumber camp can be the only clue to an unscouted settlement.
        for k in self.known.values().filter(|k| !self.war.cleared.contains(&k.owner)
            && matches!(k.kind, B::Mill | B::MiningCamp | B::LumberCamp)) {
            anchors.entry(k.owner).or_insert(*k);
        }
        for c in self.war.contacts.values().filter(|c| c.kind == U::Villager) {
            if self.war.blocked.contains_key(&c.owner) { continue; }
            anchors.entry(c.owner).or_insert(Known {
                owner: c.owner, kind: B::House, area: super::around(c.tile, 0),
            });
        }
        if anchors.is_empty() {
            for c in self.war.contacts.values().filter(|c| {
                c.power > 0.0 && c.seen + 35 * turn.hz > turn.now && !near(c.tile, home, 32)
            }) {
                anchors.entry(c.owner).or_insert(Known {
                    owner: c.owner, kind: B::House, area: super::around(c.tile, 0),
                });
            }
        }
        let mut best: Option<(f64, u64, TileCoord, Opening)> = None;
        for (owner, anchor) in anchors {
            let goal = anchor.center();
            let mut forts = 0;
            let mut trainers = 0;
            for k in self.known.values().filter(|k| k.owner == owner && near(k.center(),goal,45)) {
                if fort(k.kind) { forts += if k.kind == B::Castle { 3 } else { 1 }; }
                if self.war.trains(k.kind) { trainers += 1; }
            }
            if forts > 0 && rams == 0 { continue; }
            let forward = front_point(army, goal);
            let distance = gap(forward, goal) * 0.8 + gap(home, goal) * 0.2;
            let mut defenders = 0.0;
            let mut witnesses = 0.0_f64;
            let mut third = 0.0;
            for c in self.war.contacts.values().filter(|c| near(c.tile, goal, 52)) {
                let age = (turn.now - c.seen) / turn.hz;
                let memory = 1.0 - 0.75 * (age as f64 / 210.0).min(1.0);
                if c.owner == owner {
                    defenders += c.power * memory;
                    if age <= 20 { witnesses += 1.0; }
                } else if age <= 25 {
                    third += c.power;
                }
            }
            let loss: f64 = self.war.deaths.iter()
                .filter(|d| d.owner == owner && near(d.tile, goal, 76))
                .map(|d| d.value * (1.0 - ((turn.now - d.at) as f64 / (150 * turn.hz) as f64)))
                .sum();
            let counter = self.war.counter.is_some_and(|(r, until)| r == owner && until > turn.now);
            let opening = if counter { Opening::Counter } else if loss >= 7.0 && loss >= defenders * 0.22 {
                Opening::Collapse
            } else { Opening::Superior };
            let base = match opening {
                Opening::Collapse | Opening::Counter => 39.0,
                _ => 59.0 - late * 0.45,
            };
            let uncertainty = if witnesses > 4.0 { 0.0 } else { 8.0 };
            let learned = self.war.resistance.get(&owner).map(|&(threat, _)| threat);
            if self.war.blocked.contains_key(&owner)
                && !(opening == Opening::Collapse && learned.is_some_and(|p| loss >= 18.0_f64.max(p)))
            {
                continue;
            }
            let resistance = (learned.unwrap_or(0.0) - loss).max(0.0);
            let needed = (base + uncertainty + (forts as f64 * 2.0).min(16.0))
                .max(1.34 * defenders.max(resistance) + 10.0) + third * 0.7;
            if strength < needed { continue; }
            let priority = match opening {
                Opening::Counter => 14.0,
                Opening::Collapse => 12.0 + loss.min(14.0),
                Opening::Superior => 0.0,
            };
            let score = priority - distance * 0.56 - defenders * 0.72 - third * 0.6
                - (forts * 6 + trainers.min(15) * 2) as f64
                - if trainers == 0 { 44.0 } else { 0.0 }
                + witnesses.min(12.0) * 0.5;
            if best.is_none_or(|b| score > b.0) {
                best = Some((score, owner, goal, opening));
            }
        }
        best.map(|(_, owner, goal, why)| (owner, goal, why))
    }

    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let Some(home) = self.home else { return };
        let world = turn.world;
        if !self.due("field command", turn.now, turn.hz) { return; }
        let enemies = world.visible_enemies();
        let mine = world.my_units(None);
        if self.due("roster", turn.now, 6 * turn.hz) {
            self.learn_roster(turn, &mine);
        }
        self.update_contacts(turn, &enemies);
        let scout_id = world.primary_unit_id();
        let mut towns = Vec::new();
        let mut camps = Vec::new();
        for b in world.my_complete_buildings(None) {
            match b.kind() {
                B::TownCenter => towns.push(b.center()),
                B::LumberCamp | B::MiningCamp | B::Mill | B::Castle => camps.push(b.center()),
                _ => {}
            }
        }
        let threats: Vec<Unit> = enemies.iter().copied().filter(|u| {
            dangerous(world, u) && !self.profile(u.kind()).naval
                && (near(u.tile(), home, 32) || towns.iter().any(|&at| near(u.tile(), at, 26))
                    || camps.iter().any(|&at| near(u.tile(), at, 12) && towns.iter().any(|&t| near(at,t,28)))) 
                && !self.known.values().any(|k| fort(k.kind) && near(k.center(),u.tile(),12) 
                    && !near(home,u.tile(),15))
        }).collect();
        self.observe_raid(turn, &threats, home);
        let army: Vec<Unit> = mine.iter().copied().filter(|u| {
            u.id() != scout_id && u.commanded_by().is_none()
                && (u.is_military() || u.kind() == U::Scout) && !self.profile(u.kind()).naval
        }).collect();
        let lookout = self.manage_scouts(turn, home, scout_id, &mine, &army, !threats.is_empty());
        let mut field: Vec<Unit> = army.into_iter().filter(|u| !self.war.scouts.contains(&u.id())).collect();
        let available = field.len();
        let threatened_town = threats.first().map_or(home, |e| {
            towns.iter().min_by_key(|&&at| distance_squared(at, e.tile())).copied().unwrap_or(home)
        });
        let threat_power = self.power(&threats);
        // Never bleed a siege column back to a distant skirmish when the
        // camera happens to pass home. Local reinforcements handle the alarm.
        let guard_size = if available < 29 {
            if threats.is_empty() { available / 6 } else { available }
        } else {
            ((available / 5).clamp(9, 70) + (threat_power * 0.88) as usize).min(available)
        };
        // Keep defenders near the town and assignments stable. There is no global recall
        // for a small raid, so a remote winning fight can continue.
        field.sort_unstable_by_key(|u| {
            let profile = self.profile(u.kind());
            let distance = distance_squared(u.tile(), threatened_town);
            let loyalty = if self.war.reserve.contains(&u.id()) { 2 } else { 1 };
            let role = if profile.siege { 4 } else if profile.rider { 2 } else { 1 };
            let serving = self.war.reserve.contains(&u.id());
            let priority = if profile.siege { 4 } else if serving && distance <= 44*44 { 0 }
                else if distance <= 45*45 { 1 } else { 2 };
            (priority, distance * role / loyalty, u.id())
        });
        let nonsiege = field.iter().filter(|u| !self.profile(u.kind()).siege).count();
        let mut guard: Vec<_> = field.drain(..guard_size.min(nonsiege)).collect();
        self.war.reserve = guard.iter().map(Unit::id).collect();
        self.man_roofs(turn, &guard, &threats);
        field.retain(|u| !self.war.taking_cover.contains_key(&u.id()));
        guard.retain(|u| !self.war.taking_cover.contains_key(&u.id()));

        let mut campaign = self.war.campaign.take();
        let age = world.economy().map_or(Age::Dark, |e| e.age());
        if campaign.is_none() && age >= Age::Castle
            && self.due("choose front", turn.now, 4 * turn.hz)
            && let Some((owner, goal, why)) = self.pick_opening(turn, home, &field, age)
        {
            self.war.launches += 1;
            self.war.counter = self.war.counter.filter(|(r, _)| *r != owner);
            eprintln!("{}s {why:?} on {owner} at {goal:?} with {}", world.seconds(), field.len());
            campaign = Some(Campaign { owner, goal, target: None, best: f64::MAX,
                progress: turn.now, landing: None, waypoint: None,
                stage: None, sweeping: None, trail: vec![], breached: None, rally: None, reformed: false });
        }
        let mut front = None;
        if let Some(mut c) = campaign {
            if field.len() >= 4 && self.campaign_step(turn, &mut c, &field, &enemies) {
                front = Some(front_point(&field, c.goal));
                self.war.campaign = Some(c);
            } else {
                self.war.blocked.insert(c.owner, turn.now + 145 * turn.hz);
                guard.append(&mut field);
            }
        } else {
            guard.append(&mut field);
        }
        if let Some(at) = self.trek.as_ref().map(|t| t.at)
            && guard.len() >= 12 && threats.len() < 6
        {
            let escort_count = (guard.len() / 4).clamp(4, 15);
            guard.sort_unstable_by_key(|u| (distance_squared(u.tile(), at), u.id()));
            let escort: Vec<_> = guard.drain(..escort_count).collect();
            let danger: Vec<_> = enemies.iter().copied().filter(|u| {
                dangerous(world, u) && near(u.tile(), at, 25)
            }).collect();
            self.guard(turn, at, &escort, &danger);
        }
        if threats.is_empty() && towns.len() > 1 {
            let mut garrisons = BTreeMap::<TileCoord, Vec<Unit>>::new();
            for u in guard {
                let post = towns.iter().min_by_key(|&&at| distance_squared(at, u.tile()))
                    .copied().unwrap_or(home);
                garrisons.entry(post).or_default().push(u);
            }
            for (post, units) in garrisons {
                self.guard(turn, post, &units, &[]);
            }
        } else {
            self.guard(turn, threatened_town, &guard, &threats);
        }

        if self.due("watch", turn.now, 2 * turn.hz) {
            self.war.look += 1;
            let slot = self.war.look % 8;
            let alarm = !threats.is_empty()
                || self.home_hit > 0 && turn.now < self.home_hit + 12 * turn.hz;
            let focused = if let Some((at, until)) = self.war.alarm
                && turn.now <= until && (front.is_none() || slot % 2 == 0)
            {
                at
            } else if world.seconds() < 90 || slot == 0 || alarm && slot % 2 == 0 {
                threatened_town
            } else if slot == 7 {
                lookout.or(front).unwrap_or(home)
            } else {
                front.or(lookout).unwrap_or(home)
            };
            turn.orders.focus_view(Some(focused));
            self.war.camera = Some(focused);
        }
    }

    fn guard(&mut self, turn: &mut Turn<'_>, home: TileCoord, army: &[Unit], threats: &[Unit]) {
        if threats.is_empty() && army.iter().all(|u| near(u.tile(), home, 18)) { return; }
        let nearest = threats.iter().min_by_key(|u| distance_squared(u.tile(), home));
        if let Some(enemy) = nearest {
            let solid = self.power(army) >= self.power(threats) * 0.72;
            if solid || near(enemy.tile(), home, 8) {
                let close: Vec<_> = army.iter().copied().filter(|u| near(u.tile(), enemy.tile(), 17)).collect();
                self.engage(turn, &close, threats, None);
                let from: Vec<_> = army.iter().copied().filter(|u| !near(u.tile(), enemy.tile(), 17)).collect();
                let to = self.standable(turn.world, enemy.tile());
                self.march(turn, &from, to, 7, true);
                return;
            }
        }
        let to = self.standable(turn.world, home);
        self.march(turn, army, to, 15, nearest.is_some());
    }

    fn man_roofs(&mut self, turn: &mut Turn<'_>, guard: &[Unit], threats: &[Unit]) {
        self.war.taking_cover.retain(|_, until| *until > turn.now);
        if !self.due("manning", turn.now, 3 * turn.hz) { return; }
        let w = turn.world;
        let roofs = w.my_complete_buildings(None).into_iter().filter(|b| {
            matches!(b.kind(), B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
        });
        for roof in roofs {
            let at = roof.center();
            let foes = threats.iter().filter(|e| near(e.tile(), at, 17)).count();
            let field = guard.iter().filter(|u| near(u.tile(), at, 18)).count();
            if foes == 0 && self.war.camera.is_none_or(|cam| near(cam, at, 48)) {
                let ready: Vec<_> = roof.garrison().iter().filter(|g| {
                    let p = self.profile(g.kind);
                    p.ranged && !p.siege && g.kind != U::Villager
                }).map(|g| g.id).collect();
                for id in ready {
                    if turn.sent >= 39 { break; }
                    self.send(turn, Order::Ungarrison { building: roof.id(), unit: Some(id) },
                        Ask::Other("sally from roof"));
                }
            }
            if foes < 4 || field > foes * 2 || turn.sent >= 38 { continue; }
            let free = usize::from(roof.garrison_capacity()).saturating_sub(roof.garrison().len());
            // Town Centers still need room for threatened workers.
            let beds = if roof.kind() == B::TownCenter { free.saturating_sub(6) } else { free };
            if beds == 0 { continue; }
            let mut candidates: Vec<_> = guard.iter().filter(|u| {
                near(u.tile(), at, 13) && !self.war.taking_cover.contains_key(&u.id())
                    && {
                        let p = self.profile(u.kind());
                        p.ranged && !p.rider && !p.siege && !p.naval
                    }
            }).collect();
            candidates.sort_unstable_by_key(|u| (distance_squared(u.tile(), at), u.id()));
            let units: Vec<_> = candidates.iter().take(beds.min(8)).map(|u| u.id()).collect();
            if !units.is_empty() {
                for &id in &units {
                    self.war.taking_cover.insert(id, turn.now + 12 * turn.hz);
                }
                self.send(turn, Order::GarrisonSelection { units, building: roof.id() }, Ask::Other("man roof"));
            }
        }
    }

    fn campaign_step(&mut self, turn: &mut Turn<'_>, c: &mut Campaign, army: &[Unit], enemies: &[Unit]) -> bool {
        let world = turn.world;
        let center = front_point(army, c.goal);
        let mut towns: Vec<_> = self.known.iter().filter(|(id, k)| {
            k.owner == c.owner && !self.bad_target(**id)
        }).map(|(&id, &k)| (id, k)).collect();
        let active = towns.iter().any(|&(_, k)| !k.kind.is_wall() && !k.kind.is_gate()
            && self.war.trains(k.kind));
        // A cleared settlement still has camps worth searching. Give the
        // advance party two minutes to check each district for survivors.
        if active {
            c.sweeping = None;
            self.war.cleared.remove(&c.owner);
        } else {
            let since = *c.sweeping.get_or_insert(turn.now);
            if turn.now > since + 115 * turn.hz {
                self.war.cleared.insert(c.owner);
                return false;
            }
        }
        towns.retain(|&(_, k)| self.war.trains(k.kind));
        let prey = enemies.iter().filter(|u| {
            self.owners.get(c.owner as usize) == Some(&u.owner())
                && (u.kind() == U::Villager || dangerous(world, u))
        }).min_by_key(|u| distance_squared(u.tile(), center));
        let mut target = towns.into_iter().min_by_key(|&(id, k)| {
            let distance = gap(center, k.center());
            let stick = if Some(id) == c.target { 11.0 } else { 0.0 };
            // Eliminate local production as we advance. A TC gets priority
            // over the surrounding Barracks only within the same district.
            let class = match k.kind {
                B::TownCenter => -14.0, B::Castle => 2.0, B::Market | B::Dock => 7.0, _ => 0.0,
            };
            ((distance + class - stick) as i32, id)
        });
        if let Some((_, k)) = target {
            c.goal = k.center();
        } else {
            if !c.trail.iter().any(|&t| near(center, t, 8)) { c.trail.push(center); }
            let trace = self.war.contacts.values().filter(|e| {
                e.owner == c.owner && e.seen + 80 * turn.hz > turn.now
                    && !c.trail.iter().any(|&t| near(e.tile, t, 8))
            }).min_by_key(|e| (turn.now.saturating_sub(e.seen) / (20 * turn.hz), distance_squared(e.tile, center)));
            let leads = self.known.values().filter(|k| {
                k.owner == c.owner && !c.trail.iter().any(|&t| near(t,k.center(),11))
                    && matches!(k.kind,B::House | B::MiningCamp | B::LumberCamp | B::Mill | B::Blacksmith | B::Farm)
            });
            let site = leads.min_by_key(|k| (k.kind == B::House || k.kind == B::Farm,
                distance_squared(k.center(), center)));
            if let Some(at) = prey.map(Unit::tile).or_else(|| trace.map(|e| e.tile))
                .or_else(|| site.map(Known::center)) {
                c.goal = at;
            } else {
                self.war.cleared.insert(c.owner);
                return false;
            }
        }
        // Never bypass a fort covering the approach to a lesser target.
        if let Some((&id, &k)) = self.known.iter().filter(|(id,k)| {
            fort(k.kind) && !self.bad_target(**id)
                && near(center, k.center(), 26)
                && (near(k.center(), c.goal, 13)
                    || near(k.center(),center,14)
                    || gap(k.center(),c.goal) + 6.0 < gap(center,c.goal))
        }).min_by_key(|(id,k)| (distance_squared(center, k.center()) - if c.target == Some(**id) { 160 } else { 0 }, **id)) {
            target = Some((id,k));
            c.goal = k.center();
        }
        let target_id = target.map(|(id, _)| id);
        let distance = gap(center, c.goal);
        let damaged = target_id.and_then(|id| world.building(id)).is_some_and(|b| {
            b.visible && b.state.last_hit.is_some_and(|hit| {
                turn.now.saturating_sub(hit.tick.0) < 12 * turn.hz
                    && world.unit(hit.attacker).is_some_and(|u| u.mine)
            })
        });
        if target_id != c.target {
            c.stage = None;
            c.landing = None;
        }
        if target_id != c.target || distance + 2.0 < c.best || damaged {
            c.progress = turn.now;
            c.best = distance;
            c.target = target_id;
        }
        if turn.now > c.progress + (if distance < 15.0 { 150 } else { 95 }) * turn.hz {
            if let Some(id) = target_id {
                self.bad_targets.insert(id, turn.now + 180 * turn.hz);
            }
            eprintln!("{}s stalled against {} at {:?}, {} tiles short", world.seconds(), c.owner, c.goal, distance as u32);
            return false;
        }
        let local: Vec<Unit> = enemies.iter().copied().filter(|u| {
            near(center, u.tile(), 28) && (dangerous(world, u)
                || self.owners.get(c.owner as usize) == Some(&u.owner()) && u.kind() == U::Villager)
        }).collect();
        let radius = (18.0 + (army.len() as f64).sqrt()).min(44.0) as i32;
        let close: Vec<Unit> = army.iter().copied().filter(|u| near(u.tile(), center, radius)).collect();
        let danger: Vec<Unit> = local.iter().copied().filter(|u| dangerous(world, u)).collect();
        // Compare local forces before entering a fight, including another realm's army.
        let enemy_power = self.power(&danger);
        let local_power = self.power(&close);
        if let Some((rally, until)) = c.rally {
            let mass = army.iter().filter(|u| near(u.tile(), rally, 18)).count();
            if turn.now < until && mass * 3 < army.len() * 2 {
                self.march(turn, army, rally, 9, false);
                return true;
            }
            c.rally = None;
            c.progress = turn.now;
        }
        if enemy_power > 11.0 && enemy_power > 1.16 * local_power {
            if !c.reformed && army.len().saturating_sub(close.len()) >= 5
                && self.power(army) >= enemy_power * 0.98
            {
                let axis = danger.iter().min_by_key(|u| distance_squared(u.tile(), center))
                    .map_or(c.goal, Unit::tile);
                let back = self.standable(world, toward(center, axis, -16));
                if world.land_reachable(center, back) {
                    c.rally = Some((back, turn.now + 40 * turn.hz));
                    c.reformed = true;
                    self.march(turn, army, back, 9, false);
                    return true;
                }
            }
            eprintln!("{}s withdrew from {}: {:.0} against {:.0} nearby", world.seconds(), c.owner, local_power, enemy_power);
            self.war.resistance.insert(c.owner, (enemy_power * 0.8, turn.now + 450 * turn.hz));
            return false;
        }
        let visible = target_id.and_then(|id| world.building(id)).filter(|b| b.visible);
        let wall = if turn.now > c.progress + 22 * turn.hz && distance > 9.0 {
            self.known.iter().filter(|(id, k)| {
                (k.kind.is_wall() || k.kind.is_gate()) && !self.bad_target(**id)
                    && near(center, k.center(), 13) && gap(k.center(), c.goal) < distance
            }).min_by_key(|(_, k)| distance_squared(center, k.center()))
                .and_then(|(&id, _)| world.building(id)).filter(|b| b.visible)
        } else {
            None
        };
        let building = wall.as_ref().or(visible.as_ref()).map(|b| (b.id(), b.kind(), b.center()));
        let besieging = target.is_some_and(|(_, k)| fort(k.kind));
        let siege_here = close.iter().any(|u| self.profile(u.kind()).siege && near(u.tile(), c.goal, 25));
        let mass = close.len() >= (army.len() * 2 / 5).clamp(12, 72);
        // The server hides foreign garrisons. Treat every TC as manned.
        // Close only after the ram reaches the line. Once committed, finish
        // a breach even if the last ram dies while striking the building.
        if besieging && distance < 38.0 && c.breached != target_id {
            if siege_here && mass {
                c.breached = target_id;
                c.stage = None;
            } else {
                if c.stage.is_none_or(|(t,_)| !near(t,c.goal,25) || near(t,c.goal,14)
                    || self.bad_goals.contains_key(&t)) {
                    let wait = self.standable(world, toward(c.goal, center, 21));
                    c.stage = Some((wait,turn.now));
                }
                let post = c.stage.map_or(center, |s| s.0);
                let mut screening = Vec::new();
                let mut marching = Vec::new();
                for &u in army {
                    if near(u.tile(), post, 7) && !near(u.tile(), c.goal, 13) {
                        screening.push(u);
                    } else { marching.push(u); }
                }
                let outside: Vec<_> = danger.iter().copied().filter(|e| {
                    near(e.tile(), post, 10) && !near(e.tile(), c.goal, 14)
                }).collect();
                self.engage(turn, &screening, &outside, None);
                self.march(turn, &marching, post, 3, false);
                return true;
            }
        }
        self.engage(turn, &close, &local, building);
        if c.landing.is_none_or(|t| !near(t, c.goal, 12) || self.bad_goals.contains_key(&t)) {
            c.landing = Some(self.standable(world, c.goal));
            c.waypoint = None;
        }
        let landing = c.landing.unwrap_or(c.goal);
        if distance > 14.0 && self.due("check crossing", turn.now, 5 * turn.hz) {
            c.waypoint = if world.land_reachable(center, landing) {
                None
            } else {
                if distance < 145.0 && turn.now > c.progress + 10 * turn.hz {
                    self.bridge(turn, center, c.goal);
                }
                world.land_frontier(center, c.goal).map(|edge| self.standable(world, edge))
                    .or(c.waypoint)
            };
        } else if distance <= 14.0 {
            c.waypoint = None;
        }
        let mut to = c.waypoint.unwrap_or(landing);
        // On long marches bound the distance the faster troops can run
        // ahead. The rear and new recruits head directly to the same point.
        if distance > 42.0 && c.waypoint.is_none() {
            if c.stage.is_none_or(|(t,start)| near(t,center,9) || self.bad_goals.contains_key(&t)
                || turn.now > start + 46 * turn.hz || gap(t,c.goal) > distance + 8.0) {
                let step = world.land_route(center, landing).and_then(|path| path.get(28).copied())
                    .unwrap_or_else(|| toward(center,c.goal,26));
                c.stage = Some((self.standable(world,step),turn.now));
            }
            if let Some((stage,_)) = c.stage { to = stage; }
        }
        if c.waypoint.is_some() && near(center, to, 8) && !near(to, landing, 10) {
            // Hold the bank while the builders work, instead of selecting the army
            // for a move the pathfinder cannot satisfy.
            if turn.now > c.progress + 12 * turn.hz {
                self.bridge(turn, center, c.goal);
            }
            return true;
        }
        let follow: Vec<Unit> = army.iter().copied().filter(|u| {
            !near(u.tile(), center, radius) || self.war.orders.get(&u.id()).is_none_or(|o| {
                o.target.is_none() || u.idle() && turn.now > o.at + 2 * turn.hz || turn.now > o.at + 18 * turn.hz && u.state.attack_target.is_none()
            })
        }).collect();
        self.march(turn, &follow, to, if active { 4 } else { 1 }, true);
        true
    }

    /// Nearby platoons pick separate targets. Keep attack orders long enough to shoot
    /// or reach melee range, and send rams to structures while their escort meets units.
    fn engage(&mut self, turn: &mut Turn<'_>, units: &[Unit], enemies: &[Unit],
        building: Option<(EntityId, B, TileCoord)>)
    {
        let mut parties = BTreeMap::<(i32, i32, u8), Vec<EntityId>>::new();
        let world = turn.world;
        let mut uses = BTreeMap::<EntityId, usize>::new();
        let forts: Vec<_> = if building.is_none() && !enemies.is_empty() {
            self.known.values().filter(|k| fort(k.kind)).map(Known::center).collect()
        } else { Vec::new() };
        let mut contacts = Vec::new();
        for &enemy in enemies {
            if !self.bad_target(enemy.id()) {
                contacts.push((enemy, self.profile(enemy.kind())));
            }
        }
        for u in units {
            let p = self.profile(u.kind());
            let role = if p.siege { 0 } else if p.line == U::Spearman { 1 }
                else if p.ranged { 2 } else if p.rider { 3 } else { 4 };
            let side = if enemies.is_empty() { 26 } else { 7 };
            let cell = (u.tile().x.div_euclid(side), u.tile().y.div_euclid(side), role);
            parties.entry(cell).or_default().push(u.id());
        }
        for ((_, _, role), ids) in parties {
            let siege = role == 0;
            let ranged = role == 2;
            if turn.sent >= 45 { break; }
            for part in ids.chunks(if siege || enemies.is_empty() { 48 } else if units.len() > 220 { 13 } else { 6 }) {
                let Some(at) = world.unit(part[0]).map(|u| u.tile()) else { continue };
                let hard = building.is_some_and(|(_, k, _)| fort(k));
                let unit_target = contacts.iter().filter(|(e, _)| {
                    near(e.tile(), at, if ranged { 14 } else { 20 })
                        && (!hard || e.kind() != U::Villager || near(e.tile(), at, 4))
                        && !forts.iter().any(|&f| near(e.tile(), f, 12) && !near(at, f, 12))
                }).min_by_key(|(e, p)| {
                    let matchup = match role {
                        1 | 3 | 4 if p.siege && building.is_none() => -17.0,
                        2 if p.siege => 17.0,
                        1 if p.rider => -16.0,
                        2 if p.line == U::Skirmisher => 12.0,
                        3 if p.line == U::Spearman => 21.0,
                        3 if p.ranged => -10.0,
                        _ => 0.0,
                    };
                    (gap(e.tile(), at) * 4.0 + f64::from(e.health()) * 4.0
                        + uses.get(&e.id()).copied().unwrap_or(0) as f64 * 2.0
                        + matchup
                        + if e.kind() == U::Villager { 16.0 } else { 0.0 }) as i32
                }).map(|(enemy, _)| enemy);
                let structure = building.filter(|(id, _, b)| !self.bad_target(*id)
                    && near(at, *b, if siege { 37 } else { 20 }));
                let target = if siege {
                    structure.map(|b| (b.0, b.2, true))
                } else {
                    unit_target.map(|u| (u.id(), u.tile(), false))
                        .or_else(|| structure.map(|b| (b.0, b.2, true)))
                };
                let Some((id, tile, raze)) = target else { continue };
                let selected: Vec<_> = part.iter().copied().filter(|unit| {
                    let Some(last) = self.war.orders.get(unit) else { return true };
                    if last.target != Some(id) {
                        return last.target.is_none() || turn.now >= last.at + 3 * turn.hz;
                    }
                    turn.now >= last.at + 4 * turn.hz && world.unit(*unit).is_some_and(|u| {
                        u.idle() || u.state.attack_target != Some(id) && turn.now >= last.at + 12 * turn.hz
                    })
                }).collect();
                if selected.is_empty() || turn.sent >= 45 { continue; }
                *uses.entry(id).or_default() += selected.len();
                for &unit in &selected {
                    self.war.orders.insert(unit, MoveOrder { goal: tile, at: turn.now,
                        target: Some(id), attack_move: true });
                }
                self.send(turn, Order::AttackSelection { units: selected, target: id },
                    if raze { Ask::Raze(id) } else { Ask::Foe(id) });
            }
        }
    }

    fn march(&mut self, turn: &mut Turn<'_>, army: &[Unit], to: TileCoord, slack: i32, attack_move: bool) {
        let mut parties = BTreeMap::<(i32, i32, bool), Vec<EntityId>>::new();
        for u in army {
            if near(u.tile(), to, slack) { continue; }
            if self.war.orders.get(&u.id()).is_some_and(|o| {
                o.attack_move == attack_move && o.target.is_none() && near(o.goal, to, 4)
                    && turn.now < o.at + if u.idle() { 6 } else { 35 } * turn.hz
            }) { continue; }
            let p = self.profile(u.kind());
            parties.entry((u.tile().x.div_euclid(25), u.tile().y.div_euclid(25), p.siege))
                .or_default().push(u.id());
        }
        for ids in parties.into_values() {
            for part in ids.chunks(45) {
                if turn.sent >= 48 { return; }
                for &id in part {
                    self.war.orders.insert(id, MoveOrder { goal: to, at: turn.now, target: None, attack_move });
                }
                self.send(turn, Order::FormationMove { units: part.to_vec(), formation: Formation::Box,
                    to, queued: false, attack_move }, Ask::Goal(to));
            }
        }
    }

    fn manage_scouts(&mut self, turn: &mut Turn<'_>, home: TileCoord, primary: EntityId,
        mine: &[Unit], army: &[Unit], raided: bool) -> Option<TileCoord>
    {
        let w = turn.world;
        let live: BTreeSet<_> = mine.iter().map(Unit::id).collect();
        self.war.scouts.retain(|id| live.contains(id));
        self.war.scout_goals.retain(|id, _| live.contains(id));
        if live.contains(&primary) { self.war.scouts.insert(primary); }
        let wanted = match army.len() { 0..=14 => 1, 15..=39 => 2, 40..=89 => 4,
            _ if self.war.campaign.is_none() => 12, _ => 6 };
        if self.war.scouts.len() < wanted && !raided && self.due("new scout", turn.now, 5 * turn.hz) {
            let recruit = army.iter().filter(|u| !self.war.scouts.contains(&u.id()) && near(home, u.tile(), 45)
                && self.war.profiles.get(&u.kind()).is_none_or(|p| !p.siege))
                .min_by_key(|u| (!u.state.can_auto_scout, distance_squared(home, u.tile()), u.id()));
            if let Some(u) = recruit { self.war.scouts.insert(u.id()); }
        }
        let eyes: Vec<Unit> = mine.iter().copied().filter(|u| self.war.scouts.contains(&u.id())).collect();
        let scout = *eyes.get((self.war.look + self.war.look / 8) % eyes.len().max(1))?;
        if w.seconds() < 90 && scout.kind() == U::Scout && !self.war.no_auto {
            if self.due("autoscout", turn.now, 5 * turn.hz) && !scout.state.auto_scout {
                self.send(turn, Order::AutoScout { unit: scout.id(), enabled: true }, Ask::Other("autoscout"));
            }
            return Some(home);
        }
        let at = scout.tile();
        if scout.health() < 0.85 && self.due("scout escape", turn.now, 6 * turn.hz)
            && let Some(threat) = w.visible_enemies().into_iter()
                .filter(|e| dangerous(w, e) && near(e.tile(), at, 10))
                .min_by_key(|e| (distance_squared(e.tile(), at), e.id()))
        {
            let to = self.standable(w, toward(at, threat.tile(), -13));
            if w.land_reachable(at, to) {
                self.war.scout_goals.insert(scout.id(), (to, turn.now + 48 * turn.hz));
                self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
                return Some(at);
            }
        }
        let active = self.war.scout_goals.get(&scout.id()).is_some_and(|&(to, until)| {
            turn.now < until && !near(at, to, 4) && !self.bad_goals.contains_key(&to)
                && (!scout.idle() || until > turn.now + 42 * turn.hz)
        });
        if !active && self.due("scout step", turn.now, 2 * turn.hz) {
            let next = if w.seconds() < 95 {
                const RING: [(i32, i32); 8] =
                    [(15, 0), (11, 11), (0, 15), (-11, 11), (-15, 0), (-11, -11), (0, -15), (11, -11)];
                let (x, y) = RING[self.war.circle % RING.len()];
                self.war.circle += 1;
                Some(self.standable(w, TileCoord::new(home.x + x, home.y + y)))
            } else {
                self.scout_destination(turn, at, home)
            };
            if let Some(to) = next.filter(|&t| !near(t, at, 3)) {
                self.war.scout_goals.insert(scout.id(), (to, turn.now + 48 * turn.hz));
                self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
            }
        }
        Some(at)
    }

    fn scout_destination(&mut self, turn: &mut Turn<'_>, at: TileCoord, home: TileCoord) -> Option<TileCoord> {
        let w = turn.world;
        let (width, height) = w.map_size();
        if self.known.is_empty() && w.seconds() >= 900 {
            // Search beyond the local watershed. Even without an exact land
            // proof, the server may know a winding path through the fog.
            let step = (self.war.look / 2) as i32;
            let col = (step * 5 + 2) % 7;
            let row = (step / 7 * 3 + step * 2 + 1) % 7;
            let point = TileCoord::new(width * (2*col+1) / 14, height * (2*row+1) / 14);
            if !near(home, point, 40) && w.visibility(point) == Visibility::Unexplored {
                if step % 3 == 0 && !self.bad_goals.contains_key(&point) {
                    return Some(point);
                }
                if let Some(edge) = w.land_frontier(at, point)
                    && gap(at,point) > gap(edge,point) + 10.0 {
                    return Some(self.standable(w,edge));
                }
            }
        }
        if self.known.is_empty() && w.seconds() < 900 {
            let center = TileCoord::new(width / 2, height / 2);
            let far = TileCoord::new(width - 1 - home.x, height - 1 - home.y);
            for goal in [far, center] {
                if let Some(edge) = w.land_frontier(at, goal)
                    && gap(at, goal) > 20.0 && gap(edge, goal) + 5.0 < gap(at, goal)
                {
                    let to = self.standable(w, edge);
                    if !self.bad_goals.contains_key(&to) && w.land_reachable(at, to) {
                        return Some(to);
                    }
                }
            }
        }
        let step = (width.max(height) / 25).max(12);
        let mut spots = Vec::new();
        for y in (step / 2..height).step_by(step as usize) {
            for x in (step / 2..width).step_by(step as usize) {
                let tile = TileCoord::new(x, y);
                if self.war.surveyed.get(&tile).is_some_and(|t| *t > turn.now) { continue; }
                let fog = match w.visibility(tile) {
                    Visibility::Unexplored => 0,
                    Visibility::Explored => 160,
                    Visibility::Visible => 330,
                };
                let cost = gap(at, tile) as i32 + fog + if near(tile, home, 28) { 40 } else { 0 };
                spots.push((cost, tile));
            }
        }
        // Sample the outskirts of remembered towns to see fresh wounds. Scout goals
        // are spread over different sides of each town and away from standing forts.
        let phase = self.war.look % 4;
        for town in self.known.values().filter(|k| k.kind == B::TownCenter) {
            let c = town.center();
            let offset = [(22, 0), (0, 22), (-22, 0), (0, -22)][phase];
            let tile = TileCoord::new((c.x + offset.0).clamp(2, width - 3),
                (c.y + offset.1).clamp(2, height - 3));
            if self.war.surveyed.get(&tile).is_none_or(|t| *t <= turn.now) && !near(at, tile, 12) {
                let battle = self.war.deaths.iter().any(|d| d.owner == town.owner && near(d.tile, c, 60));
                spots.push((gap(at, tile) as i32 + if battle { -45 } else { 17 }, tile));
            }
        }
        spots.sort_unstable();
        for &(_, goal) in spots.iter().take(6) {
            self.war.surveyed.insert(goal, turn.now + 140 * turn.hz);
            let to = w.land_frontier(at, goal).map(|edge| self.standable(w, edge));
            if let Some(to) = to.filter(|&to| !near(to, at, 5) && w.land_reachable(at, to)) {
                return Some(to);
            }
        }
        if let Some(&(_, goal)) = spots.first()
            && turn.world.seconds() > 900
        {
            self.bridge(turn, at, goal);
        }
        None
    }

    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if !turn.research.contains(&aoe_sdk::Tech::FeudalAge)
            || turn.bank.wood < 100 || turn.bank.stone < 35 || !self.due("field bridge", turn.now, 30 * turn.hz) {
            return;
        }
        let w = turn.world;
        if w.my_buildings(Some(B::Bridge)).iter().any(|b| !b.complete() && near(b.center(), at, 40)) {
            return;
        }
        let bank = w.land_frontier(at, goal).unwrap_or(at);
        let mut occupied = BTreeSet::new();
        occupied.extend(w.my_units(None).iter().map(Unit::tile));
        occupied.extend(w.visible_enemies().iter().map(Unit::tile));
        let shifts = [(0, 0), (0, 4), (0, -4), (4, 0), (-4, 0), (0, 8), (0, -8), (8, 0), (-8, 0)];
        let span = shifts.into_iter().find_map(|(x, y)| {
            let origin = TileCoord::new(bank.x + x, bank.y + y);
            let (from, to) = w.find_bridge_site(origin, goal)?;
            (!occupied.contains(&from) && !occupied.contains(&to)
                && !self.bad_sites.iter().any(|(tile, _)| *tile == from)
                && w.land_reachable(at, from)).then_some((from, to))
        });
        let Some((from, to)) = span else { return };
        let mut hands: Vec<_> = w.my_units(Some(U::Villager)).into_iter().filter(|u| {
            near(u.tile(), from, 95) && !matches!(u.state.task, UnitTask::Building | UnitTask::Seeding)
                && w.land_reachable(u.tile(), from)
        }).collect();
        hands.sort_unstable_by_key(|u| (distance_squared(u.tile(), from), u.id()));
        let builders: Vec<_> = hands.iter().take(6).map(Unit::id).collect();
        if !builders.is_empty() {
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Site(B::Bridge, from));
        }
    }
}
