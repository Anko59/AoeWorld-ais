//! Bows under command. An arrow flies to a fixed point: it hits only who still stands within half a
//! tile of it, so against men on the march a bow needs Ballistics or a short distance. A bow stands
//! still only while it is drawn; the time between two shots is free, and it is spent walking away
//! from the swords. So every bow is followed by its own arrows: when the next shot is due, just as
//! many shoot at one man as it takes to kill him, and all others keep their distance. How long a
//! kind draws and reloads is learnt by watching, for each people has its own.
//! This runs between the ordinary decisions too, because a volley does not wait two seconds.
use super::{Ai, NONE, Out, View, fort, near};
use aoe_sdk::{EntityId, Order, Tech, TileCoord, Unit, UnitKind as U, World};
use std::collections::{BTreeMap, BTreeSet};

const TILE: f64 = 1024.0;
type P = (f64, f64);

#[derive(Clone, Copy, Default)]
struct Bow {
    kind: u16,
    bite: i32,
    /// The tick of the last arrow seen, and when the next may leave.
    shot: u64,
    ready: u64,
    aim: Option<(EntityId, u64)>,
    step: Option<(P, u64)>,
    /// A rider on his way out: he turns only when he has room for the next shot.
    away: bool,
}

#[derive(Default)]
pub struct Bows {
    book: BTreeMap<EntityId, Bow>,
    /// Ticks between two arrows of one kind, as seen: technologies and peoples change it.
    period: BTreeMap<u16, u64>,
    /// Ticks from the order to the arrow of a bow that is ready.
    draw: BTreeMap<u16, u64>,
    /// How far each kind shoots, with the technologies we have.
    reach: BTreeMap<u16, f64>,
    /// What an arrow of each kind takes off a man in mail.
    force: BTreeMap<u16, i32>,
    lead: bool,
    counted: u64,
    /// Arrows in the air: at whom, when they land, what they take.
    flying: Vec<(EntityId, u64, i32)>,
    towns: Vec<TileCoord>,
    forts: Vec<TileCoord>,
    /// Sent under a roof by the war, until when.
    pub hiding: BTreeMap<EntityId, u64>,
    /// Whom this module leads: nobody else gives them orders.
    pub led: BTreeSet<EntityId>,
    /// Where the fight is that has to be watched.
    pub eye: Option<TileCoord>,
    pub hot: bool,
    /// Arrows, steps back, advances.
    pub tally: [u32; 3],
}

struct Foe {
    id: EntityId,
    at: P,
    left: i32,
    melee: bool,
    rider: bool,
    moving: bool,
    target: Option<EntityId>,
    worth: f64,
}

pub(super) fn spot(u: &Unit) -> P {
    let p = u.position();
    (f64::from(p.x) / TILE, f64::from(p.y) / TILE)
}

fn off(a: P, b: P) -> f64 {
    ((a.0 - b.0) * (a.0 - b.0) + (a.1 - b.1) * (a.1 - b.1)).sqrt()
}

fn tile(p: P) -> TileCoord {
    TileCoord::new(p.0.floor() as i32, p.1.floor() as i32)
}

impl Bows {
    fn bite(&self, u: &Unit) -> i32 {
        self.force.get(&(u.kind() as u16)).copied().unwrap_or(3)
    }

    /// Whether the quick looks are worth it.
    pub fn near_fight(&self) -> bool {
        !self.book.is_empty()
    }

    pub fn describe(&self) -> String {
        format!(
            "bows {} arrows {} steps {} advances {} period {:?} draw {:?}",
            self.book.len(), self.tally[0], self.tally[1], self.tally[2], self.period, self.draw
        )
    }
}

impl Ai {
    pub(super) fn bow(&self, kind: U) -> bool {
        let t = self.of(kind);
        t.ranged
            && !t.siege
            && !t.naval
            && !super::battery::bolt(kind)
            && !matches!(kind, U::Monk | U::King | U::Villager)
    }

    /// What changes slowly, once for each ordinary decision.
    pub(super) fn string_bows(&mut self, v: &View<'_>) {
        self.bows.lead = v.eco.has_researched(Tech::Ballistics);
        let kinds: BTreeSet<U> = v.men.iter().map(Unit::kind).filter(|k| self.bow(*k)).collect();
        for k in kinds {
            let d = Self::draw_of(v, k);
            self.bows.reach.insert(k as u16, d.range);
            self.bows.force.insert(k as u16, (d.attack - 3).max(1));
        }
        self.bows.towns.clone_from(&v.towns);
        self.bows.forts =
            self.known.values().filter(|k| fort(k.kind)).map(super::Known::at).collect();
    }

    /// Our own arrows tell when each bow shot.
    fn count_arrows(&mut self, w: &World, bows: &[Unit]) {
        let tick = w.tick();
        let hz = u64::from(w.tick_hz()).max(1);
        let mut newest = self.bows.counted;
        for p in w.projectiles() {
            if p.id <= self.bows.counted {
                continue;
            }
            newest = newest.max(p.id);
            let Some(id) = p.attacker else { continue };
            let Some(bow) = self.bows.book.get_mut(&id) else { continue };
            if p.launched.0 <= bow.shot {
                continue;
            }
            let pause = p.launched.0 - bow.shot;
            let known = self.bows.period.entry(bow.kind).or_insert(2 * hz);
            if bow.shot > 0 && pause >= hz && pause < *known {
                *known = pause;
            }
            bow.shot = p.launched.0;
            bow.ready = bow.shot + *known;
            if let Some((target, _)) = bow.aim.take() {
                self.bows.tally[0] += 1;
                self.bows.flying.push((target, p.impact.0, bow.bite));
            }
        }
        // An arrow that lands between two looks was never seen: its bow must not wait for ever.
        for u in bows {
            let kind = u.kind() as u16;
            if let Some(aoe_sdk_action::Started(at)) = aoe_sdk_action::of(u)
                && let Some(b) = self.bows.book.get(&u.id())
                && b.shot > at
                && b.shot < at + 2 * hz
            {
                self.bows.draw.insert(kind, b.shot - at);
            }
        }
        self.bows.counted = newest;
        self.bows.flying.retain(|f| f.1 > tick);
    }

    /// The way back for a group: away from the swords, over open ground, towards our own land.
    fn way_back(&self, w: &World, at: P, swords: &[P], refuge: Option<P>, home: f64) -> Option<P> {
        let mut best: Option<(f64, P)> = None;
        for k in 0..16 {
            let a = f64::from(k) * std::f64::consts::TAU / 16.0;
            let d = (a.cos(), a.sin());
            let mut open = 0.0;
            for s in 1..=6 {
                let far = f64::from(s) * 1.4;
                let p = tile((at.0 + d.0 * far, at.1 + d.1 * far));
                let under = |q: TileCoord| {
                    self.bows.forts.iter().any(|f| near(*f, q, 9))
                        || self.fence.reached((f64::from(q.x) + 0.5, f64::from(q.y) + 0.5))
                };
                if w.passable(p) != Some(true) || under(p) && !under(tile(at)) {
                    break;
                }
                open += 1.0;
            }
            if open < 2.0 {
                continue;
            }
            let p = (at.0 + d.0 * 4.0, at.1 + d.1 * 4.0);
            let room = swords.iter().map(|s| off(*s, p)).fold(14.0, f64::min);
            let mut score = room + open * 0.45;
            if let Some(r) = refuge {
                let far = off(r, at).max(1.0);
                score += home * (d.0 * (r.0 - at.0) + d.1 * (r.1 - at.1)) / far;
            }
            if best.is_none_or(|b| score > b.0) {
                best = Some((score, d));
            }
        }
        best.map(|b| b.1)
    }

    /// One look at every bow that has an enemy near.
    pub(super) fn skirmish(&mut self, w: &World, o: &mut Out<'_>, men: &[Unit], enemies: &[Unit]) {
        self.bows.led.clear();
        self.bows.eye = None;
        self.bows.hot = false;
        let tick = w.tick();
        self.bows.hiding.retain(|_, until| *until > tick);
        let bows: Vec<Unit> = men
            .iter()
            .filter(|u| self.bow(u.kind()) && !self.bows.hiding.contains_key(&u.id()))
            .copied()
            .collect();
        if bows.is_empty() {
            self.bows.book.clear();
            return;
        }
        let alive: BTreeSet<EntityId> = bows.iter().map(Unit::id).collect();
        self.bows.book.retain(|id, _| alive.contains(id));
        for b in &bows {
            let kind = b.kind() as u16;
            let bite = self.bows.force.get(&kind).copied().unwrap_or(3);
            let entry = self.bows.book.entry(b.id()).or_default();
            (entry.kind, entry.bite) = (kind, bite);
        }
        self.count_arrows(w, &bows);
        let soldiers: Vec<&Unit> = enemies
            .iter()
            .filter(|e| e.alive() && e.is_military() && !self.of(e.kind()).naval)
            .collect();
        // Bows that shoot at something we do not see call for the camera.
        self.bows.eye = bows
            .iter()
            .find(|u| u.state.attack_target.is_some_and(|t| w.unit(t).is_none() && w.building(t).is_none()))
            .map(Unit::tile);
        if soldiers.is_empty() {
            return;
        }
        // Groups of bows that stand together: squares of seven tiles that touch.
        let mut cells: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
        for (i, b) in bows.iter().enumerate() {
            let t = b.tile();
            cells.entry((t.x.div_euclid(7), t.y.div_euclid(7))).or_default().push(i);
        }
        let mut groups: Vec<Vec<usize>> = Vec::new();
        while let Some(first) = cells.first_key_value().map(|x| *x.0) {
            let mut open = vec![first];
            let mut group = Vec::new();
            while let Some(c) = open.pop() {
                let Some(members) = cells.remove(&c) else { continue };
                group.extend(members);
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if cells.contains_key(&(c.0 + dx, c.1 + dy)) {
                            open.push((c.0 + dx, c.1 + dy));
                        }
                    }
                }
            }
            groups.push(group);
        }
        groups.sort_by_key(|g| std::cmp::Reverse(g.len()));
        let cap = (o.sent + 26).min(90);
        for group in groups.into_iter().take(6) {
            self.volleys_of(w, o, &bows, &group, men, &soldiers, cap);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn volleys_of(
        &mut self,
        w: &World,
        o: &mut Out<'_>,
        bows: &[Unit],
        group: &[usize],
        men: &[Unit],
        soldiers: &[&Unit],
        cap: usize,
    ) {
        let tick = w.tick();
        let hz = u64::from(w.tick_hz()).max(1);
        let spots: Vec<P> = group.iter().map(|i| spot(&bows[*i])).collect();
        let count = spots.len() as f64;
        let c = (
            spots.iter().map(|p| p.0).sum::<f64>() / count,
            spots.iter().map(|p| p.1).sum::<f64>() / count,
        );
        let wide = spots.iter().map(|p| off(*p, c)).fold(0.0, f64::max);
        let mut foes: Vec<Foe> = Vec::new();
        for e in soldiers {
            let at = spot(e);
            if off(at, c) > wide + 13.0 || !spots.iter().any(|p| off(*p, at) < 13.0) {
                continue;
            }
            let t = self.of(e.kind());
            let coming: i32 =
                self.bows.flying.iter().filter(|f| f.0 == e.id()).map(|f| f.2).sum();
            foes.push(Foe {
                id: e.id(),
                at,
                left: i32::from(e.state.hp) - coming,
                melee: !t.ranged && !t.siege && !super::battery::bolt(e.kind()),
                rider: t.rider,
                moving: e.state.moving,
                target: e.state.attack_target,
                worth: t.worth.max(0.3),
            });
        }
        if foes.is_empty() {
            return;
        }
        if !self.bows.hot {
            self.bows.eye = Some(tile(c));
        }
        self.bows.hot = true;
        let shield: Vec<P> = men
            .iter()
            .filter(|u| {
                let t = self.of(u.kind());
                !t.ranged && !t.siege && u.kind() != U::Monk
            })
            .map(spot)
            .filter(|p| off(*p, c) < wide + 10.0)
            .collect();
        let ours: f64 = group.iter().map(|i| self.of(bows[*i].kind()).worth).sum::<f64>()
            + shield.len() as f64;
        let theirs: f64 = foes.iter().map(|f| f.worth).sum();
        let refuge = self
            .bows
            .towns
            .iter()
            .map(|t| (f64::from(t.x), f64::from(t.y)))
            .min_by(|a, b| off(*a, c).total_cmp(&off(*b, c)));
        let sheltered = refuge.is_some_and(|r| off(r, c) < 9.0);
        let bold = sheltered || ours > theirs * 0.8;
        let swords: Vec<P> = foes.iter().filter(|f| f.melee).map(|f| f.at).collect();
        let back = self.way_back(w, c, &swords, refuge, if bold { 1.0 } else { 3.0 });

        let mut shooters: Vec<(usize, Vec<(usize, f64)>)> = Vec::new();
        let mut advance: BTreeMap<usize, Vec<EntityId>> = BTreeMap::new();
        for (slot, i) in group.iter().enumerate() {
            let unit = &bows[*i];
            let id = unit.id();
            let kind = unit.kind() as u16;
            self.bows.led.insert(id);
            let at = spots[slot];
            let reach = self.bows.reach.get(&kind).copied().unwrap_or(4.0);
            let mounted = self.of(unit.kind()).rider;
            let bare = if mounted { hz * 9 / 10 } else if w.civilisation().is_some() { hz * 4 / 10 } else { 0 };
            let draw = self.bows.draw.get(&kind).copied().unwrap_or(bare);
            let bow = self.bows.book.get(&id).copied().unwrap_or_default();
            // The bow is drawn before the reload ends, so that the arrow leaves at once.
            let primed = tick + 1 + draw >= bow.ready;
            if bow.aim.is_some_and(|(_, since)| tick <= since.max(bow.ready.saturating_sub(draw)) + draw + 3) {
                continue;
            }
            let sword = foes
                .iter()
                .filter(|f| f.melee)
                .map(|f| (off(f.at, at), f))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            // Swords that are busy with our own line hunt nobody.
            let held = sword.is_some_and(|(_, f)| {
                f.target != Some(id) && shield.iter().any(|s| off(*s, f.at) < 2.3)
            });
            let blade = sword.map_or(99.0, |s| s.0);
            let ridden = sword.is_some_and(|s| s.1.rider) && !held;
            let keep = if held { 2.3 } else { (reach - 0.9).min(6.2) };
            // A rider draws for a whole second and in the next gains less than a sword made good in
            // that time. So he does not step after each shot: he shoots until the swords are near,
            // rides well clear of them, and turns again.
            let away = mounted && !held && blade < if bow.away { 5.0_f64.min(reach - 0.3) } else { 2.9 };
            if let Some(b) = self.bows.book.get_mut(&id) {
                b.away = away;
            }
            let step = if mounted { away } else { blade < keep && !ridden };
            // Nobody draws a bow with a sword at his throat, if he can still get away.
            let throat = if mounted { away } else { draw > 1 && blade < 1.0 + draw as f64 / hz as f64 && !held && step };
            if primed && !throat {
                let sure = if self.bows.lead { 99.0 } else { 3.4 };
                let mut marks: Vec<(usize, f64)> = foes
                    .iter()
                    .enumerate()
                    .map(|(k, f)| (k, off(f.at, at)))
                    .filter(|(k, d)| *d <= reach + 0.1 && (!foes[*k].moving || *d < sure))
                    .collect();
                marks.sort_by(|a, b| a.1.total_cmp(&b.1));
                marks.truncate(24);
                if !marks.is_empty() {
                    shooters.push((*i, marks));
                    continue;
                }
                if !step {
                    let first = foes
                        .iter()
                        .enumerate()
                        .map(|(k, f)| (off(f.at, at), k))
                        .min_by(|a, b| a.0.total_cmp(&b.0));
                    // Who does not come to us is gone after, in a body and with the odds.
                    if let Some((d, k)) = first
                        && bold
                        && d > reach
                        && unit.state.attack_target.is_none()
                        && (!foes[k].moving || d > reach + 3.0)
                        && {
                            // Nobody follows a man under the arrows of his town.
                            let (f, part) = (foes[k].at, (d - reach).max(0.0) / d);
                            !self.fence.reached((
                                at.0 + (f.0 - at.0) * part,
                                at.1 + (f.1 - at.1) * part,
                            ))
                        }
                    {
                        advance.entry(k).or_default().push(id);
                    }
                    continue;
                }
                // Men come on whom an arrow would miss: they are awaited, not fled from.
                if blade > 3.4 {
                    continue;
                }
            }
            if !step || o.sent >= cap {
                continue;
            }
            let Some(d) = back else { continue };
            let mut to = None;
            for turn in [0.0_f64, 0.6, -0.6, 1.2, -1.2] {
                let (s, k) = turn.sin_cos();
                let way = (d.0 * k - d.1 * s, d.0 * s + d.1 * k);
                let far = if mounted { 5.5 } else { 3.4 };
                let p = (at.0 + way.0 * far, at.1 + way.1 * far);
                let mid = (at.0 + way.0 * 1.7, at.1 + way.1 * 1.7);
                if w.passable(tile(p)) == Some(true)
                    && w.passable(tile(mid)) == Some(true)
                    && swords.iter().all(|s| off(*s, p) > blade.min(3.0))
                    && (!self.fence.reached(p) || self.fence.reached(at))
                {
                    to = Some(p);
                    break;
                }
            }
            let Some(p) = to else { continue };
            if bow.step.is_some_and(|(q, since)| {
                unit.state.moving && off(q, p) < 2.2 && tick < since + hz
            }) {
                continue;
            }
            if let Some(b) = self.bows.book.get_mut(&id) {
                b.step = Some((p, tick));
                b.aim = None;
            }
            self.bows.tally[1] += 1;
            self.send(o, Order::Move { unit: id, to: tile(p) }, "bow step", NONE, 0);
        }

        // Just as many at each man as it takes, the most dangerous and the weakest first.
        let mut booked: BTreeMap<usize, Vec<EntityId>> = BTreeMap::new();
        while !shooters.is_empty() && booked.len() < 14 {
            let mut within: BTreeMap<usize, i32> = BTreeMap::new();
            for (i, marks) in &shooters {
                for (k, _) in marks {
                    *within.entry(*k).or_default() += self.bows.bite(&bows[*i]);
                }
            }
            let pick = within
                .iter()
                .filter(|(k, _)| foes[**k].left > 0)
                .map(|(k, sum)| {
                    let f = &foes[*k];
                    let falls = (f64::from(*sum) / f64::from(f.left)).min(1.0);
                    let close = spots.iter().map(|p| off(*p, f.at)).fold(9.0, f64::min);
                    let hunts = f.target.is_some_and(|t| self.bows.book.contains_key(&t));
                    let score = f.worth * falls * falls * (60.0 / f64::from(f.left.max(8)))
                        * (1.5 - close * 0.1).max(0.4)
                        * if hunts { 1.3 } else { 1.0 };
                    (score, *k)
                })
                .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))
                .map(|x| x.1);
            let Some(k) = pick else { break };
            let mut able: Vec<(f64, usize)> = shooters
                .iter()
                .enumerate()
                .filter_map(|(n, (_, m))| m.iter().find(|x| x.0 == k).map(|x| (x.1, n)))
                .collect();
            able.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut gone = Vec::new();
            for (_, n) in able {
                if foes[k].left <= 0 {
                    break;
                }
                let i = shooters[n].0;
                foes[k].left -= self.bows.bite(&bows[i]);
                booked.entry(k).or_default().push(bows[i].id());
                gone.push(n);
            }
            gone.sort_unstable();
            for n in gone.into_iter().rev() {
                shooters.swap_remove(n);
            }
        }
        // Whoever is left over takes the man next to him.
        for (i, marks) in &shooters {
            booked.entry(marks[0].0).or_default().push(bows[*i].id());
        }
        for (k, units) in booked {
            let target = foes[k].id;
            let fresh: Vec<EntityId> = units
                .iter()
                .copied()
                .filter(|id| {
                    w.unit(*id).is_some_and(|u| {
                        u.state.attack_target != Some(target) || u.state.moving
                    })
                })
                .collect();
            if !fresh.is_empty() && o.sent >= cap {
                continue;
            }
            for id in &units {
                if let Some(b) = self.bows.book.get_mut(id) {
                    b.aim = Some((target, tick));
                    b.step = None;
                }
            }
            if !fresh.is_empty() {
                self.send(o, Order::AttackSelection { units: fresh, target }, "bow", NONE, 0);
            }
        }
        for (k, units) in advance {
            if o.sent >= cap {
                break;
            }
            self.bows.tally[2] += 1;
            self.send(o, Order::AttackSelection { units, target: foes[k].id }, "bow", NONE, 0);
        }
    }

    /// Orders of the war for men who are under command here do not count.
    pub(super) fn spare_bows(&self, order: Order) -> Option<Order> {
        let led = &self.bows.led;
        if led.is_empty() {
            return Some(order);
        }
        let free = |units: Vec<EntityId>| {
            let rest: Vec<EntityId> = units.into_iter().filter(|u| !led.contains(u)).collect();
            (!rest.is_empty()).then_some(rest)
        };
        match order {
            Order::FormationMove { units, formation, to, queued, attack_move } => free(units)
                .map(|units| Order::FormationMove { units, formation, to, queued, attack_move }),
            Order::AttackSelection { units, target } => {
                free(units).map(|units| Order::AttackSelection { units, target })
            }
            Order::GarrisonSelection { units, building } => {
                free(units).map(|units| Order::GarrisonSelection { units, building })
            }
            Order::Move { unit, .. } if led.contains(&unit) => None,
            other => Some(other),
        }
    }
}

/// When a unit began to draw, as the engine shows it.
mod aoe_sdk_action {
    use aoe_sdk::Unit;
    pub struct Started(pub u64);
    pub fn of(u: &Unit) -> Option<Started> {
        let text = format!("{:?}", u.state.native_action?);
        let digits: String = text.chars().filter(char::is_ascii_digit).collect();
        (text.starts_with("AttackStarted")).then(|| digits.parse().ok()).flatten().map(Started)
    }
}
