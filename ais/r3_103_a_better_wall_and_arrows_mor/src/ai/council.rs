//! The war council. Every plan is played through in numbers (reckon.rs) before anybody walks: which
//! realm to march at and with how many, how many must stay with the fields, whether a host stands,
//! joins its own tail or goes home, which of the raids at home gets which men, and what the
//! schools make next.
use super::{
    Ai, Ask, Turn, gap, near,
    reckon::{self, Body, Outcome, Steel, fight, stat},
    toward, trains,
};
use aoe_sdk::{
    Age, Building, BuildingKind as B, EntityId, Order, TileCoord, Unit, UnitKind as U,
    distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// An enemy soldier somebody saw.
#[derive(Clone, Copy)]
pub struct Foe {
    pub owner: u64,
    pub at: u64,
    pub worth: f64,
    pub kind: U,
    pub tile: TileCoord,
    pub health: f64,
}

/// What a host does about the men in front of it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stand {
    Fight,
    Join,
    Home,
}

pub struct Plan {
    pub victim: u64,
    pub stay: usize,
    pub score: f64,
    pub outcome: Outcome,
}

/// Arrows of an enemy roof in one volley: nobody sees who sits inside.
fn volley(kind: B) -> f64 {
    match kind {
        B::TownCenter => 6.,
        B::Castle => 9.,
        B::GuardTower | B::Keep => 3.,
        B::WatchTower => 2.,
        _ => 0.,
    }
}

fn walk(kind: U, tiles: f64) -> f64 {
    tiles.max(0.) / stat(kind).speed
}

impl Ai {
    /// Enemy arrows that fall around a place.
    fn roofs_near(&self, body: &mut Body, at: TileCoord, reach: i32, seconds: u64) {
        let bolt = 5. + body.steel.arrow;
        for k in self.known.values() {
            let n = volley(k.kind);
            if n > 0. && near(k.center(), at, reach) {
                let bolt = if k.kind == B::Castle { 11. + body.steel.arrow } else { bolt };
                body.fort(if seconds < 900 { n / 2. } else { n }, bolt);
            }
        }
    }

    /// Everybody who may stand in the way at an enemy town: those we saw, and as many more as a
    /// realm has at this hour if nobody has looked lately.
    fn garrison_of(&self, turn: &Turn<'_>, owner: u64, at: TileCoord, eyes: bool) -> Body {
        let seconds = turn.world.seconds();
        let mut body = Body::new(Steel::guess(seconds));
        let mut seen = 0.;
        for f in self.war.foes.values().filter(|f| f.owner == owner) {
            let age = (turn.now.saturating_sub(f.at) / turn.hz) as f64;
            let sure = if age < 60. { 1. } else if age < 240. { 0.85 } else { 0.5 };
            let far = gap(f.tile, at);
            // Men who are far away may never come.
            let there = if far < 50. { 1. } else if far < 110. { 0.6 } else { 0.25 };
            seen += sure;
            body.add(f.kind, sure * there, f.health, walk(f.kind, far - 8.).min(60.));
        }
        if !eyes {
            let prior = reckon::usual(seconds) * 0.6;
            let missing = prior - seen;
            if missing > 1. {
                for (kind, part) in reckon::common(seconds) {
                    body.add(*kind, missing * part, 1., 10.);
                }
            }
        }
        self.roofs_near(&mut body, at, 11, seconds);
        body
    }

    /// The smallest number of men who hold the town with its arrows against what was seen near it.
    pub fn home_guard(&mut self, turn: &Turn<'_>, home: TileCoord, men: &[Unit]) -> usize {
        if men.is_empty() {
            return 8;
        }
        let world = turn.world;
        let seconds = world.seconds();
        let towns: Vec<TileCoord> =
            world.my_buildings(Some(B::TownCenter)).iter().map(Building::center).collect();
        let mut armies: BTreeMap<u64, Body> = BTreeMap::new();
        for f in self.war.foes.values() {
            let far = towns.iter().map(|t| gap(*t, f.tile)).fold(gap(home, f.tile), f64::min);
            let age = turn.now.saturating_sub(f.at) / turn.hz;
            if far > 75. || age > 300 {
                continue;
            }
            let part = if far < 45. { 1. } else { 0.6 };
            armies
                .entry(f.owner)
                .or_insert_with(|| Body::new(Steel::guess(seconds)))
                .add(f.kind, part, f.health, 0.);
        }
        let mut raid = Body::new(Steel::guess(seconds));
        for (kind, part) in reckon::common(seconds) {
            raid.add(*kind, reckon::usual(seconds) * 0.16 * part, 1., 0.);
        }
        for body in armies.into_values() {
            if body.worth() > raid.worth() {
                raid = body;
            }
        }
        let steel = Steel::ours(&turn.research);
        let castle = world.my_complete_buildings(Some(B::Castle)).len().min(1) as f64;
        for k in [8, 12, 17, 24, 32, 42, 54, 70, 90, 120, 160] {
            if k >= men.len() {
                break;
            }
            let mut ours = Body::new(steel);
            let part = k as f64 / men.len() as f64;
            for u in men {
                ours.add(u.kind(), part, f64::from(u.health()), 0.);
            }
            ours.fort(4. + 7. * castle, 6. + steel.arrow);
            let end = fight(&ours, &raid, 8., 90., false);
            if end.won() && end.ours > 0.4 {
                return k;
            }
        }
        men.len()
    }

    /// Every rival, every size of the host: the plan with the best end, if any is worth the walk.
    pub fn council(
        &mut self,
        turn: &Turn<'_>,
        from: TileCoord,
        home: TileCoord,
        men: &[Unit],
        taken: &[u64],
        least: usize,
    ) -> Option<Plan> {
        let guard = self.war.keep.max(6);
        let steel = Steel::ours(&turn.research);
        let mut rivals: BTreeMap<u64, (f64, TileCoord)> = BTreeMap::new();
        for (_, k) in self.known.iter().filter(|(id, k)| trains(k.kind) && !self.bad_target(**id)) {
            let far = gap(k.center(), from) + 0.4 * gap(k.center(), home);
            let entry = rivals.entry(k.owner).or_insert((far, k.center()));
            if far < entry.0 {
                *entry = (far, k.center());
            }
        }
        let mut order: Vec<&Unit> = men.iter().collect();
        // The wounded stay at home.
        order.sort_by_key(|u| (u.health() < 0.55, u.id()));
        let mut best: Option<Plan> = None;
        for (owner, (far, at)) in rivals {
            let theirs = self.garrison_of(turn, owner, at, false);
            let prize: f64 = self
                .known
                .values()
                .filter(|k| k.owner == owner && near(k.center(), at, 30))
                .map(|k| match k.kind {
                    B::TownCenter => 900.,
                    B::Castle => 300.,
                    kind if trains(kind) => 260.,
                    B::House | B::Farm => 25.,
                    _ => 60.,
                })
                .sum::<f64>()
                .min(3600.)
                + self
                    .war
                    .prey
                    .values()
                    .filter(|(who, t, _)| *who == owner && near(*t, at, 40))
                    .count() as f64
                    * 50.;
            for extra in [0, men.len() / 6, men.len() / 3] {
                let stay = guard + extra;
                if men.len() < stay + least {
                    continue;
                }
                let mut ours = Body::new(steel);
                ours.men(order.iter().take(men.len() - stay).copied(), |_| 0.);
                let end = fight(&ours, &theirs, 10., 120., false);
                if !end.won() || end.ours < 0.5 {
                    continue;
                }
                let mut score = end.gain(1.2) + prize * end.ours - far * 5.;
                if self.war.feared.get(&owner).is_some_and(|until| *until > turn.now) {
                    score -= 900.;
                }
                if taken.contains(&owner) {
                    score -= 1600.;
                }
                if turn.world.land_known(from)
                    && !turn.world.land_reachable(from, self.standable(turn.world, at))
                {
                    score -= 700.;
                }
                if best.as_ref().is_none_or(|b| score > b.score) {
                    best = Some(Plan { victim: owner, stay, score, outcome: end });
                }
            }
        }
        best.filter(|b| b.score > 0.)
    }

    /// Stand, fall back on our own tail, or go home: whichever ends best.
    #[allow(clippy::too_many_arguments)]
    pub fn weigh(
        &mut self,
        turn: &Turn<'_>,
        group: &[Unit],
        late: &[Unit],
        enemies: &[Unit],
        center: TileCoord,
        home: TileCoord,
        spread: i32,
    ) -> (Stand, Outcome) {
        let seconds = turn.world.seconds();
        let armed: Vec<&Unit> = enemies
            .iter()
            .filter(|e| e.is_military() && near(e.tile(), center, spread + 16))
            .collect();
        let mut crowd: BTreeMap<u64, usize> = BTreeMap::new();
        for e in &armed {
            *crowd.entry(e.owner().0.into()).or_default() += 1;
        }
        let main = crowd.iter().max_by_key(|(who, n)| (**n, **who)).map(|(who, _)| *who);
        let mut theirs = Body::new(Steel::guess(seconds));
        for e in &armed {
            // Two realms at one place also strike at each other.
            let part = if Some(u64::from(e.owner().0)) == main { 1. } else { 0.55 };
            let far = gap(e.tile(), center) - f64::from(spread);
            theirs.add(e.kind(), part, f64::from(e.health()), walk(e.kind(), far));
        }
        // Who stepped out of sight a moment ago is still there.
        let shown: BTreeSet<EntityId> = armed.iter().map(|e| e.id()).collect();
        for (id, f) in &self.war.foes {
            if !shown.contains(id)
                && turn.now < f.at + 20 * turn.hz
                && near(f.tile, center, spread + 14)
                && turn.world.unit(*id).is_none()
            {
                theirs.add(f.kind, 0.7, f.health, 6.);
            }
        }
        let open = theirs.clone();
        self.roofs_near(&mut theirs, center, 11, seconds);
        let calm = Outcome { ours: 1., theirs: 0., ..Outcome::default() };
        if theirs.worth() < 200. && (theirs.arrows <= 0. || group.len() >= 25) {
            return (Stand::Fight, calm);
        }
        let steel = Steel::ours(&turn.research);
        let mut ours = Body::new(steel);
        ours.men(group, |_| 0.);
        let alone = ours.clone();
        ours.men(late, |u| walk(u.kind(), gap(u.tile(), center) - f64::from(spread)));
        let stand = fight(&ours, &theirs, 6., 75., false);
        let whole = ours.worth();
        if theirs.worth() < 200. {
            // Only a roof shoots. Enough hands take it down, few only die under it.
            let hold = stand.ours > 0.45;
            return (if hold { Stand::Fight } else { Stand::Home }, stand);
        }
        // A fight half won is not left: the back of a runner is easily hit.
        let mut best = (stand.gain(1.) + if stand.won() { 500. } else { 0. } + whole * 0.1, Stand::Fight);
        let run = fight(&alone, &open, 5., 15., true);
        let escape = -run.paid - 120. - whole * 0.04;
        if !late.is_empty() && late.len() * 5 > group.len() {
            let mut joined = Body::new(steel);
            for s in &alone.squads {
                joined.add(s.kind, s.n * run.ours, s.health, 0.);
            }
            joined.men(late, |_| 0.);
            let end = fight(&joined, &open, 8., 75., false);
            let score = end.gain(1.) + if end.won() { 500. } else { 0. } - run.paid - 100.;
            if score > best.0 {
                best = (score, Stand::Join);
            }
        }
        if escape > best.0 && stand.ours < 0.45 && gap(center, home) > 25. {
            best = (escape, Stand::Home);
        }
        (best.1, stand)
    }

    /// Home: each raid gets the nearest men who are enough for it. Who cannot win in the open
    /// stands under the arrows, and foot soldiers go inside and add their own.
    pub fn ward(
        &mut self,
        turn: &mut Turn<'_>,
        base: TileCoord,
        reserve: &[Unit],
        raiders: &[Unit],
        alarm: Option<TileCoord>,
    ) {
        let world = turn.world;
        let seconds = world.seconds();
        let steel = Steel::ours(&turn.research);
        let roofs: Vec<Building> = world
            .my_complete_buildings(None)
            .into_iter()
            .filter(|b| matches!(b.kind(), B::TownCenter | B::Castle | B::WatchTower))
            .collect();
        // Raids: whoever stands within twelve tiles of the first one belongs to it.
        let mut raids: Vec<(TileCoord, Vec<Unit>)> = Vec::new();
        let mut order: Vec<&Unit> = raiders.iter().collect();
        order.sort_by_key(|e| (!e.is_military(), distance_squared(e.tile(), base), e.id()));
        for e in order {
            if let Some(i) = raids.iter().position(|(at, _)| near(*at, e.tile(), 12)) {
                raids[i].1.push(*e);
            } else if raids.len() < 7 {
                raids.push((e.tile(), vec![*e]));
            }
        }
        let mut free: Vec<Unit> = reserve.to_vec();
        let mut outmatched = false;
        for (at, list) in raids {
            if free.is_empty() {
                break;
            }
            let mut theirs = Body::new(Steel::guess(seconds));
            theirs.men(list.iter().filter(|e| e.is_military()), |_| 0.);
            // A tower or a town is no field for a handful of guards.
            self.roofs_near(&mut theirs, at, 9, seconds);
            free.sort_by_key(|u| (distance_squared(u.tile(), at), u.id()));
            let cover: f64 = roofs
                .iter()
                .filter(|b| near(b.center(), at, 8))
                .map(|b| 1. + (b.garrison().len() as f64).min(10.))
                .sum();
            let fits = |k: usize| {
                let mut ours = Body::new(steel);
                ours.men(free.iter().take(k), |u| walk(u.kind(), gap(u.tile(), at) - 6.));
                ours.fort(cover, 6. + steel.arrow);
                fight(&ours, &theirs, 7., 80., false)
            };
            let reach = free.iter().filter(|u| near(u.tile(), at, 80)).count();
            let heads = list.len();
            let mut need = None;
            for k in [heads.div_ceil(2) + 1, heads + 2, heads * 3 / 2 + 3, heads * 2 + 4, heads * 3 + 6, reach] {
                if k > reach || k == 0 {
                    continue;
                }
                let end = fits(k);
                if theirs.heads() < 0.5 || (end.won() && end.ours > 0.6) || (k == reach && end.won()) {
                    need = Some(k);
                    break;
                }
            }
            let Some(k) = need else {
                outmatched = true;
                continue;
            };
            let party: Vec<Unit> = free.drain(..k).collect();
            let engaged = self.fight(turn, &party, &list, 18);
            let rest: Vec<Unit> =
                party.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            let to = self.standable(world, at);
            self.march(turn, &rest, to, 4, true);
        }
        self.man_roofs(turn, &roofs, &free, raiders, outmatched);
        if free.is_empty() {
            return;
        }
        let mut engaged = BTreeSet::new();
        let place = if outmatched {
            let raid = alarm.unwrap_or(base);
            // The strongest roof near the raid that is still ours.
            let post = roofs
                .iter()
                .filter(|b| b.kind() != B::WatchTower && near(b.center(), base, 40))
                .min_by_key(|b| {
                    let castle = if b.kind() == B::Castle { 300 } else { 0 };
                    (distance_squared(b.center(), raid) - castle, b.id())
                })
                .map_or(base, Building::center);
            let close: Vec<Unit> =
                raiders.iter().filter(|e| near(e.tile(), post, 9)).copied().collect();
            engaged = self.fight(turn, &free, &close, 9);
            toward(post, raid, 3)
        } else {
            let to = alarm.or_else(|| self.goal(base)).unwrap_or_else(|| {
                let (w, h) = world.map_size();
                TileCoord::new(w / 2, h / 2)
            });
            toward(base, to, 9)
        };
        let rest: Vec<Unit> = free.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
        let mut at = self.standable(world, place);
        if world.land_known(base) && !world.land_reachable(base, at) {
            at = self.standable(world, base);
        }
        self.march(turn, &rest, at, 6, !outmatched);
    }

    /// Foot soldiers under a roof add an arrow each and nobody can strike at them.
    fn man_roofs(
        &mut self,
        turn: &mut Turn<'_>,
        roofs: &[Building],
        free: &[Unit],
        raiders: &[Unit],
        outmatched: bool,
    ) {
        if !self.due("roofs", turn.now, 2 * turn.hz) {
            return;
        }
        for b in roofs.iter().filter(|b| b.kind() != B::WatchTower) {
            let close = raiders
                .iter()
                .filter(|e| e.is_military() && near(e.tile(), b.center(), 12))
                .count();
            let inside: Vec<EntityId> = b
                .garrison()
                .iter()
                .filter(|g| g.kind != U::Villager && stat(g.kind).blow > 0. && g.kind != U::Steward)
                .map(|g| g.id)
                .collect();
            if outmatched && close >= 3 {
                let room = usize::from(b.garrison_capacity()).saturating_sub(b.garrison().len() + 2);
                let mut units: Vec<&Unit> = free
                    .iter()
                    .filter(|u| {
                        let st = stat(u.kind());
                        near(u.tile(), b.center(), 8) && !st.siege && !st.rider
                    })
                    .collect();
                // The wounded first, then the bows.
                units.sort_by_key(|u| (u.health() > 0.6, stat(u.kind()).range < 3., u.id()));
                let units: Vec<EntityId> = units.iter().take(room.min(10)).map(|u| u.id()).collect();
                if !units.is_empty() {
                    let order = Order::GarrisonSelection { units, building: b.id() };
                    self.send(turn, order, Ask::Other("man roof"));
                }
            } else if !inside.is_empty() {
                for id in inside.into_iter().take(8) {
                    let order = Order::Ungarrison { building: b.id(), unit: Some(id) };
                    self.send(turn, order, Ask::Other("sortie"));
                }
            }
        }
    }

    /// Which man makes our army strongest against what the neighbours have: every kind the realm
    /// can train is added for the same money and the battle played again.
    pub fn muster(&mut self, turn: &Turn<'_>, age: Age, home: TileCoord, buildings: &[Building]) {
        if !self.due("muster", turn.now, 5 * turn.hz) {
            return;
        }
        let world = turn.world;
        let seconds = world.seconds();
        let steel = Steel::ours(&turn.research);
        let mut ours = Body::new(steel);
        let (mut heads, mut bows) = (0., 0.);
        for kind in world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military())
            .map(Unit::kind)
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            let st = stat(kind);
            if st.siege || st.blow <= 0. || matches!(kind, U::Villager | U::Scout) {
                continue;
            }
            heads += 1.;
            bows += if st.range > 2. { 1. } else { 0. };
            ours.add(kind, 1., 1., 0.);
        }
        let mut theirs = Body::new(Steel::guess(seconds));
        for f in self.war.foes.values() {
            theirs.add(f.kind, 1.6 / (1. + gap(f.tile, home) / 70.), 1., 0.);
        }
        let blind = (reckon::usual(seconds) * 0.7 - theirs.heads()).max(theirs.heads() * 0.25).max(4.);
        for (kind, part) in reckon::common(seconds) {
            theirs.add(*kind, blind * part, 1., 0.);
        }
        let lot = (ours.worth() * 0.15).max(700.);
        // An even fight tells the kinds apart best.
        let scale = (ours.worth() + lot) / theirs.worth().max(1.);
        for s in &mut theirs.squads {
            s.n *= scale;
        }
        let bank = turn.world.economy().map(|e| e.stockpile()).unwrap_or_default();
        let dear = |have: u32| (520. / (f64::from(have) + 180.)).clamp(0.5, 2.);
        let (food, wood, gold) = (dear(bank.food), dear(bank.wood), dear(bank.gold) * 1.15);
        let mut picks: Vec<(B, U, f64)> = Vec::new();
        for school in [B::Barracks, B::ArcheryRange, B::Stable] {
            let options = match world.civilisation() {
                Some(c) => c.training_options(school, age, &turn.research),
                None => rules::training_options(school, age, &turn.research),
            };
            for kind in options {
                let st = stat(kind);
                let p = rules::unit_profile(kind);
                let c = turn.unit_cost(kind);
                let price =
                    f64::from(c.food) * food + f64::from(c.wood) * wood + f64::from(c.gold) * gold;
                if !p.armed || p.siege || p.naval || price <= 0. || kind == U::Scout {
                    continue;
                }
                let mut more = ours.clone();
                more.add(kind, lot / price, 1., 0.);
                let end = fight(&more, &theirs, 9., 120., false);
                let mut score = end.ours - end.theirs;
                // Nobody takes a town with bows alone, and blades alone run after bowmen.
                let share = bows / f64::max(heads, 1.);
                if st.range > 2. {
                    score -= (share - 0.5).max(0.) * 1.5;
                } else {
                    score += 0.03 - (0.12 - share).max(0.) * if heads > 20. { 1. } else { 0. };
                }
                picks.push((school, kind, score));
            }
        }
        picks.sort_by(|a, b| b.2.total_cmp(&a.2).then((a.1 as u16).cmp(&(b.1 as u16))));
        self.war.picks = picks;
    }
}
