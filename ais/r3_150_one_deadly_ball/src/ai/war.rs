//! One army. Reassemble between bounds, only commit the strength that
//! has arrived, and turn a broken enemy line into a rush at the TC.
//! Unit dictionary, scouting and bridge helpers derived from Crown Guard.
use super::{Ai, Ask, Known, Turn, dangerous, gap, near, toward, trains};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind, UnitTask,
    Visibility, distance_squared, rules,
};
use std::collections::{BTreeMap, VecDeque};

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


#[derive(Default)]
pub struct War {
    victim: Option<u64>,
    place: Option<TileCoord>,
    mass: usize,
    mode: &'static str,
    market: Option<(TileCoord,u64)>,
    rest: u64,
    // target, closest distance, last progress
    objective: Option<(EntityId, i32, u64)>,
    avoid: BTreeMap<u64,u64>,
    // Last decisive victory and location, by realm.
    routed: BTreeMap<u64,(u64,TileCoord)>,
    pub casualties: VecDeque<(u64,u64,TileCoord)>,
    leg: Option<(TileCoord, TileCoord, u64)>,
    post: Option<(TileCoord,u64)>,
    last_attack: Option<(EntityId,u64)>,
    sent: BTreeMap<EntityId,(TileCoord,bool,u64)>,
    swept: BTreeMap<TileCoord,u64>,
    profiles: BTreeMap<u16,Profile>,
    pub engaged: bool,
    shores: Vec<(TileCoord,TileCoord)>,
    /// The rider who looks for enemies; never part of the army.
    pub spy: Option<EntityId>,
    /// Our people has no rams at all.
    pub ramless: bool,
    scout_goal: Option<(TileCoord, u64)>,
    /// This civilisation's scout takes no AutoScout: how far he has walked round the town.
    pub no_auto: bool,
    circled: usize,
    /// Enemy Villagers seen lately: whose, where and when.
    prey: BTreeMap<EntityId, (u64, TileCoord, u64)>,
    /// Enemy soldiers seen lately: whose, when, worth, kind.
    foes: BTreeMap<EntityId, (u64, u64, f64, UnitKind)>,
    /// Riders stay in memory longer: spears take time to gather.
    riders: BTreeMap<EntityId, u64>,
    /// The last raid on a town: how strong, where, when. The view is not always at home.
    alarm: Option<(f64, TileCoord, u64)>,
}

impl War {
    pub fn describe(&self) -> String {
        format!("{} mass {} at {:?} vs {:?} goal {:?}",self.mode,self.mass,self.place,self.victim,self.objective)
    }
    pub fn rally_to_market(&mut self, at: TileCoord, until: u64) {
        self.market = Some((at,until));
    }
    pub fn victims(&self) -> Vec<u64> { self.victim.into_iter().collect() }
    pub fn spearhead(&self, size: usize) -> Option<TileCoord> {
        self.place.filter(|_| self.mass >= size && self.victim.is_some())
    }
    fn release(&mut self) {
        self.victim = None;
        self.objective = None;
        self.leg = None;
        self.last_attack = None;
    }
    pub fn forgive(&mut self, owner: u64) {
        if self.victim == Some(owner) { self.release(); }
        self.prey.retain(|_, f| f.0 != owner);
        self.foes.retain(|_, f| f.0 != owner);
    }
    pub fn alarm_now(&self, now:u64, hz:u64) -> f64 {
        self.alarm.filter(|a| now < a.2 + 15*hz).map_or(0.0, |a| a.0)
    }
}
fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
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
            let p = rules::unit_profile(kind);
            let cost = rules::unit_cost(kind);
            let price = cost.food + cost.wood + cost.gold;
            let rider = rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5;
            // A Knight rides down more men than his price says; a ram fights nobody.
            let edge = if p.siege {
                0.3
            } else if rider && price > 90 {
                1.6
            } else {
                1.0
            };
            Profile {
                line: p.line,
                siege: p.siege,
                naval: p.naval,
                // The table says 1 for every blade.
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
    fn watch(&mut self, turn: &Turn<'_>, _soldiers: &[Unit], enemies: &[Unit]) {
        for e in enemies {
            let owner = self.owner_index(e.owner());
            if e.kind() == UnitKind::Villager {
                self.war.prey.insert(e.id(), (owner, e.tile(), turn.now));
            } else if dangerous(turn.world, e) {
                let p = self.profile(e.kind());
                if p.rider {
                    self.war.riders.insert(e.id(), turn.now);
                }
                self.war.foes.insert(e.id(), (owner, turn.now, p.worth, e.kind()));
            }
        }
        let (now, hz) = (turn.now, turn.hz);
        let dead = &self.fallen;
        self.war.foes.retain(|id, f| now < f.1 + 240 * hz && !dead.contains(id));
        self.war.riders.retain(|id, at| now < *at + 450 * hz && !dead.contains(id));
        self.war.prey.retain(|id, (_, tile, at)| {
            now < *at + 200 * hz
                && !dead.contains(id)
                && (now < *at + 2 * hz || turn.world.visibility(*tile) != Visibility::Visible)
        });
        self.fallen.clear();
    }

    /// Enemy riders, bowmen and blades on foot seen in the last minutes.
    pub fn foes_seen(&mut self) -> (usize, usize, usize) {
        let kinds: Vec<UnitKind> = self.war.foes.values().map(|f| f.3).collect();
        let (mut bows, mut blades) = (0, 0);
        for kind in kinds {
            let p = self.profile(kind);
            if p.rider || p.siege {
                continue;
            } else if p.ranged {
                bows += 1;
            } else {
                blades += 1;
            }
        }
        (self.war.riders.len(), bows, blades)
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

    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if turn.bank.wood < 25 || turn.bank.stone < 5 || !self.due("bridge", turn.now, 14 * turn.hz)
        {
            return;
        }
        let world = turn.world;
        let mut hands: Vec<Unit> = turn.view.units.iter().filter(|u| u.kind() == UnitKind::Villager).copied().collect();
        hands.retain(|v| !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding));
        let span = self.bridge_site.and_then(|id| world.building(id));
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
        if self.bad_sites.iter().any(|(b, _)| *b == from) {
            return;
        }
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
                self.war.swept.insert(tile, turn.now + 700 * turn.hz);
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
        if world.seconds() < 120 || world.seconds() < 780 && !self.war.no_auto {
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

}

// Cohesion is a property of the force in the field. Recruits on the road
// should neither drag its centre backwards nor vote to start a battle.
fn centre(men: &[Unit], prev: TileCoord) -> TileCoord {
    let mut density = BTreeMap::<(i32,i32), usize>::new();
    for u in men {
        let p = u.tile();
        *density.entry((p.x / 12, p.y / 12)).or_default() += 1;
    }
    let mut best = prev;
    let mut value = 0;
    for (&(x,y), &n) in &density {
        let p = TileCoord::new(x*12+6, y*12+6);
        let mut score = n;
        for i in x-1..=x+1 {
            for j in y-1..=y+1 {
                score += density.get(&(i,j)).copied().unwrap_or(0);
            }
        }
        if near(p, prev, 18) { score += score/2; }
        if score > value { value = score; best = p; }
    }
    let core: Vec<_> = men.iter().filter(|u| near(u.tile(), best, 18)).copied().collect();
    if core.is_empty() { prev } else { mean(&core) }
}

impl Ai {
    // All formations share one destination. Group by origin so the engine
    // doesn't wait for a new recruit halfway across the map to form up.
    fn march(&mut self, t: &mut Turn<'_>, men: &[Unit], to: TileCoord, fight: bool, radius: i32) {
        let mut groups = BTreeMap::<(bool, i32, i32), Vec<EntityId>>::new();
        for u in men {
            let at = u.tile();
            let last = self.war.sent.get(&u.id());
            let here = near(at,to,radius);
            if here && (u.idle() || last.is_none_or(|(p,f,_)| *f==fight && near(*p,to,radius+4))) {
                continue;
            }
            if last.is_some_and(|(p,f,when)| *f == fight && near(*p,to,if fight { 5 } else { 3 })
                && t.now < when + t.hz * if u.idle() { 5 } else { 56 }) { continue; }
            let ram = self.profile(u.kind()).siege;
            groups.entry((!ram,at.x/22,at.y/22)).or_default().push(u.id());
        }
        for g in groups.values() {
            for units in g.chunks(56) {
                if t.sent >= 88 { return; }
                for &id in units {
                    self.war.sent.insert(id,(to,fight,t.now));
                }
                self.send(t,Order::FormationMove {units:units.to_vec(),formation:Formation::Box,
                    to, queued:false,attack_move:fight},Ask::Goal(to));
            }
        }
    }

    // Value a sword by the damage it can survive and deal. A cheap
    // halberdier against champions is not a second champion.
    fn power(&mut self, u: &Unit) -> f64 {
        use UnitKind as U;
        let p = self.profile(u.kind());
        let force = match u.kind() {
            U::Champion => 1.65,
            U::TwoHandedSwordsman => 1.38,
            U::LongSwordsman => 1.13,
            U::ManAtArms => 0.79,
            U::Militia => 0.54,
            U::Pikeman | U::Spearman | U::Halberdier => 0.53,
            _ if p.siege => 0.22,
            _ => p.worth.clamp(0.55,3.8),
        };
        force * (0.25 + 0.75 * f64::from(u.health()))
    }

    // Closest known TC of each owner. If we have only found his perimeter,
    // a trainer is a lead. Ignore isolated fields left over from a conquest.
    fn targets(&self, from: TileCoord) -> BTreeMap<u64,(EntityId,Known)> {
        let mut options = BTreeMap::<u64,(EntityId,Known)>::new();
        for (&id, &k) in &self.known {
            if self.bad_target(id) || !trains(k.kind) && !matches!(k.kind,B::Mill|B::House|B::Blacksmith) { continue; }
            let rank = |k: Known| {
                let extra = match k.kind {
                    B::TownCenter => 0,
                    B::Barracks|B::ArcheryRange|B::Stable|B::SiegeWorkshop => 1,
                    B::Market|B::Castle|B::Monastery => 2,
                    B::Dock => 4,
                    _ => 3,
                };
                (extra,distance_squared(k.center(),from))
            };
            if options.get(&k.owner).is_none_or(|(_,old)| rank(k)<rank(*old)) {
                options.insert(k.owner,(id,k));
            }
        }
        options
    }

    // The enemy can hide a second line. Charge each town for troops not
    // seen, neighbouring armies that could intercept us, and fresh recruits.
    fn choose(&mut self, t: &Turn<'_>, from: TileCoord, power:f64, rams:usize,
              targets:&BTreeMap<u64,(EntityId,Known)>) -> Option<u64> {
        let mut best = None;
        let mut price = f64::MAX;
        let mut threats = BTreeMap::<u64,f64>::new();
        for &(who,at,weight,_) in self.war.foes.values() {
            let fade = if t.now < at+100*t.hz { 1.0 } else { 0.6 };
            *threats.entry(who).or_default() += weight*fade;
        }
        let minute = t.world.seconds() as f64/60.;
        let unknown = super::outlook::usual(minute)*0.45;
        let mut nearest:Vec<_> = targets.values().collect();
        nearest.sort_by_key(|(_,k)| distance_squared(from,k.center()));
        for &&(_,k) in nearest.iter().take(10) {
            let who = k.owner;
            if self.war.avoid.get(&who).is_some_and(|until| *until>t.now) { continue; }
            let at = k.center();
            let distance = gap(from,at);
            let broken = self.war.routed.contains_key(&who);
            let mut guns = 0.;
            let mut barracks = 0.;
            for b in self.known.values().filter(|b|near(at,b.center(),20)) {
                guns += match b.kind {
                    B::TownCenter => 11.,
                    B::Castle => 30.,
                    b if fort(b) => 7.,
                    _ => 0.,
                };
                if matches!(b.kind,B::Barracks|B::Stable|B::ArcheryRange) { barracks += 1.; }
            }
            let mut risk = threats.get(&who).copied().unwrap_or(0.);
            let mut intercept = 0.;
            for e in t.view.foes.iter().filter(|e| dangerous(t.world,e)) {
                if self.owners[who as usize] == e.owner() {continue;}
                let p = e.tile();
                if gap(p,from)+gap(p,at)<distance+14. {intercept += self.profile(e.kind()).worth;}
            }
            let guess = if broken { 3. } else { unknown.min(13.+barracks*12.+minute*0.52) };
            risk = risk.max(guess)+intercept;
            risk += guns * if rams >= 2 { 0.45 } else { 1.25 };
            risk += (distance/45.).min(5.)*(1.+barracks.min(7.));
            if power < risk*1.48+4. {continue;}
            if rams == 0 && !self.war.ramless && guns>0. && power < 85. && !broken {continue;}
            let score = (distance + 0.9*risk + if k.kind==B::TownCenter {0.} else {31.})
                * if broken {0.38} else {1.};
            if score < price { best = Some(who); price = score; }
        }
        best
    }

    // Once a flight is evident, strike the TC even if houses or camps
    // are closer. Keep issuing standing combat orders to the escort.
    fn storm(&mut self, t: &mut Turn<'_>, men: &[Unit], id: EntityId, k: Known, enemy: f64) {
        let at = k.center();
        let to = self.standable(t.world,at);
        let visible = t.world.building(id).is_some_and(|b| b.visible && !b.mine);
        let mut attackers = Vec::new();
        let mut ranks = Vec::new();
        let renew = self.war.last_attack.is_none_or(|(old,when)|old!=id || t.now >= when+12*t.hz);
        for u in men {
            let ram = self.profile(u.kind()).siege;
            if visible && near(u.tile(),at,if ram { 30 } else { 20 })
                && (ram || enemy < 4. || enemy*7. < self.war.mass as f64 && attackers.len()<40) {
                if renew || u.idle() && !self.war.sent.contains_key(&u.id()) {
                    self.war.sent.remove(&u.id());
                    attackers.push(u.id());
                }
            } else { ranks.push(*u); }
        }
        if !attackers.is_empty() {
            self.war.last_attack = Some((id,t.now));
            for chunk in attackers.chunks(56) {
                self.send(t,Order::AttackSelection {units:chunk.to_vec(),target:id},Ask::Raze(id));
            }
        }
        self.march(t,&ranks,to,true,2);
    }

    fn home_post(&mut self,t:&Turn<'_>,home:TileCoord)->TileCoord {
        if let Some((at,until)) = self.war.post.filter(|(_,until)| t.now < *until) {
            let _ = until;
            return at;
        }
        let border = self.gate(home);
        let at = self.standable(t.world, toward(home,border,7));
        self.war.post = Some((at,t.now+45*t.hz));
        at
    }

    pub(super) fn run_war(&mut self,t: &mut Turn<'_>) {
        let Some(home) = self.home else {return};
        let (world,now,hz)=(t.world,t.now,t.hz);
        let scout = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let mut men:Vec<_> = t.view.units.iter().filter(|u| u.alive() &&
            (u.is_military() || u.kind()==scout) && !self.profile(u.kind()).naval).copied().collect();
        let mut enemies:Vec<_> = t.view.foes.iter().filter(|e|e.alive()
            && !self.profile(e.kind()).naval).copied().collect();
        if self.war.spy.is_none() && world.seconds()<60 {
            self.war.spy = men.iter().find(|u|u.kind()==scout).map(Unit::id);
        }
        let mut spy = men.iter().find(|u|Some(u.id())==self.war.spy).copied();
        if spy.is_none() && men.len()>=14 && (self.known.len()<24 || self.war.victim.is_none()) {
            spy=men.iter().find(|u| !self.profile(u.kind()).siege).copied();
            self.war.spy=spy.map(|s|s.id());
        }
        if let Some(s)=spy {
            if !s.state.can_auto_scout {self.war.no_auto=true;}
            self.scout(t,home,s);
        }
        men.retain(|u|Some(u.id())!=self.war.spy && u.kind()!=UnitKind::Scout);
        self.watch(t,&men,&enemies);
        enemies.retain(|e| dangerous(world,e));
        while self.war.casualties.front().is_some_and(|c| now>c.0+62*hz) { self.war.casualties.pop_front(); }
        self.war.routed.retain(|_,r|now<r.0+165*hz);
        self.war.sent.retain(|id,_|!self.fallen.contains(id));
        if self.war.sent.len()>2*men.len()+150 {self.war.sent.retain(|_,v|now<v.2+60*hz);}
        let from = centre(&men,self.war.place.unwrap_or(home));
        let present:Vec<_>=men.iter().filter(|u|near(u.tile(),from,21)).copied().collect();
        let power:f64=present.iter().map(|u|self.power(u)).sum();
        let rams=present.iter().filter(|u|self.profile(u.kind()).siege).count();
        self.war.place=Some(from);
        self.war.mass=present.len();
        let mut raiders=Vec::new();
        let mut threat=0;
        let mut base=home;
        for &town in self.towns.iter().take(32) {
            let score:usize = enemies.iter().map(|u|match distance_squared(u.tile(),town) {
                0..=196=>8,197..=484=>4,485..=1024=>1,_=>0
            }).sum();
            if score>threat {base=town; threat=score;}
        }
        if threat>0 {
            raiders.extend(enemies.iter().filter(|u|near(u.tile(),base,32)).copied());
            raiders.sort_unstable_by_key(|u|distance_squared(u.tile(),base));
            let raid=mean(&raiders[..raiders.len().min(18)]);
            self.war.alarm=Some((self.worth(&raiders),raid,now));
        }
        let close:Vec<_>=enemies.iter().filter(|u|near(u.tile(),from,25)).copied().collect();
        let danger:f64=close.iter().map(|e|self.power(e)).sum();
        self.war.engaged=danger>1. || self.war.victim.is_some();
        if men.is_empty() {self.war.release();return;}
        let mut lost=BTreeMap::<u64,usize>::new();
        for &(_,owner,tile) in &self.war.casualties {
            if near(tile,from,38) {*lost.entry(owner).or_default()+=1;}
        }
        for (owner,n) in lost {
            if n>=6 && danger*2.0 < power && danger < 3.0+n as f64*0.5 {
                self.war.routed.insert(owner,(now,from));
            }
        }

        // If a real attack hits home the whole army turns. A distant
        // scout cannot interrupt a siege.
        if let Some((size,raid,_))=self.war.alarm.filter(|a|now<a.2+9*hz)
            && (self.war.victim.is_none() || near(raid,from,25)
                || size >= (men.len() as f64*0.065).clamp(5.,30.)
                || size>=3. && self.worker_losses.len()>=3) {
            if !near(raid,from,25) || !near(raid,base,27) && danger>power {
                self.war.release();
            }
            let guarding:f64=men.iter().filter(|u|near(u.tile(),raid,19)).map(|u|self.power(u)).sum();
            let charge=guarding>size*1.16 || near(raid,base,11);
            let to=self.standable(world,if charge {raid} else {toward(base,raid,4)});
            self.war.mode=if charge {"intercept"} else {"hold"};
            self.march(t,&men,to,charge,if charge{1}else{5});
            return;
        }

        let post=self.home_post(t,home);
        if danger>power*0.93+2. && !near(from,home,18) {
            if let Some(owner)=self.war.victim {self.war.avoid.insert(owner,now+105*hz);}
            self.war.release();
            self.war.rest=now+35*hz;
        }
        if now<self.war.rest {
            self.war.mode="withdraw";
            self.march(t,&men,post,false,6);
            return;
        }
        let targets=self.targets(from);
        if self.war.victim.is_some_and(|v|!targets.contains_key(&v)) {
            let victim=self.war.victim.unwrap();
            if let Some(e)=enemies.iter().filter(|e|self.owners[victim as usize]==e.owner())
                .min_by_key(|e|distance_squared(e.tile(),from)) {
                let to=self.standable(world,e.tile());
                self.war.mode="pursuit";
                self.march(t,&men,to,true,1);
                return;
            }
            self.war.release();
        }
        if self.war.victim.is_none() && t.age>=Age::Castle && present.len()>=23
            && present.len()*3>=men.len()*2 && self.due("choose",now,hz*6) {
            if let Some(owner)=self.choose(t,from,power,rams,&targets) {
                self.war.victim=Some(owner);
                eprintln!("{}s commit {} in place of {} vs {:?}, {} rams",world.seconds(),
                    present.len(),men.len(),self.owners[owner as usize],rams);
            }
        }
        let Some((id,k))=self.war.victim.and_then(|v|targets.get(&v)).copied() else {
            if targets.is_empty() && present.len()>36 {
                if let Some((to,_))=self.war.market.filter(|(_,until)|now<*until) {
                    let at=self.standable(world,to);
                    self.march(t,&men,at,true,4);
                    return;
                }
                if let Some((bank,goal))=self.war.shores.pop() {self.bridge(t,bank,goal);}
            }
            self.war.mode="muster";
            self.march(t,&men,post,false,7);
            return;
        };
        let goal=k.center();
        let d=gap(from,goal) as i32;
        let last=match self.war.objective {
            Some((old,best,since)) if old==id && d+2>=best => since,
            _=>{self.war.objective=Some((id,d,now)); now}
        };
        let routed=self.war.routed.contains_key(&k.owner);
        if now>last+120*hz && danger<3. {
            self.bad_targets.insert(id,now+240*hz);
            self.war.avoid.insert(k.owner,now+70*hz);
            self.war.release();
            self.bridge(t,from,goal);
            return;
        }
        if danger>power*0.70 && danger>=4. && d>12 {
            self.war.mode="close ranks";
            let at=self.standable(world,toward(from,goal,-6));
            self.march(t,&men,at,false,4);
            return;
        }
        if danger>=3. && (!routed || danger*6.>=power) {
            self.war.mode="battle";
            let at=close.iter().min_by_key(|e|distance_squared(e.tile(),from)).unwrap().tile();
            let to=self.standable(world,toward(at,from,-3));
            self.march(t,&men,to,true,1);
            return;
        }
        if d<=19 && (present.len()*2>=men.len() || routed || d<=11 || now>last+22*hz)
            && (rams>0 || self.war.ramless || !fort(k.kind) || d<=11 || routed || now>last+20*hz) {
            self.war.mode="breach";
            self.storm(t,&men,id,k,danger);
            return;
        }
        // One destination stays in force while the tail closes up. Walk
        // past irrelevant buildings. Direct orders start at the siege line.
        let step=if d>19 {(d-16).clamp(5,23)} else {0};
        if self.war.leg.is_none_or(|(target,at,until)|target!=goal || now>=until
            || near(at,from,7) && (present.len()*5>=men.len()*3 || routed)) {
            let raw=toward(from,goal,step);
            let mut to=self.standable(world,raw);
            if world.land_known(from) && !world.land_reachable(from,to) {
                if let Some(edge)=world.land_frontier(from,goal) {
                    to=self.standable(world,edge);
                    if near(from,to,4) {self.bridge(t,from,goal);}
                }
            }
            self.war.leg=Some((goal,to,now+36*hz));
        }
        if let Some((_,to,_))=self.war.leg {
            self.war.mode="advance";
            self.march(t,&men,to,false,5);
        }
    }
}
