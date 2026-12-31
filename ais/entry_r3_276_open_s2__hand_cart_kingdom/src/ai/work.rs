//! An order assigns a full round trip, including the return with the goods.
//! Keep those trips short. Reserve the good fields across deliveries and
//! pay for the next crop just before today's farmer finishes harvesting.
use super::{Ai, View, Out, NONE, NODE, FOE, SITE, around, key, near, gap};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Unit, Order, UnitKind as U, UnitTask as Task,
    TileCoord, ResourceKind as R, CommandResult, Tech, distance_squared, Visibility,
};
use std::collections::BTreeMap;

const FOOD: usize = 0;
const WOOD: usize = 1;
const GOLD: usize = 2;
const STONE: usize = 3;
fn resource(r: R) -> usize {
    match r {
        R::Gold => GOLD,
        R::Stone => STONE,
        R::Food => FOOD,
        R::Wood => WOOD,
    }
}

fn employed(u: &Unit) -> Option<usize> {
    u.state
        .gathering
        .map(resource)
        .or_else(|| {
            (u.state.hunt_target.is_some()
                || matches!(
                    u.state.task, Task::Seeding | Task::Farming | Task::Hunting |
                    Task::Shepherding
                ))
                .then_some(FOOD)
        })
}

#[derive(Default)]
pub struct Work {
    // When the last harvest was observed, and any lease on the next one.
    fields: BTreeMap<EntityId, (u16, u64)>,
    // Manual orders cannot identify resources from the unit record.
    // Remember our own hires and age out old reservations.
    hires: BTreeMap<EntityId, (u64, u64)>,
    pending: BTreeMap<u64, EntityId>,
    delay: BTreeMap<EntityId, (u64, u32)>,
    scan: Vec<Post>,
    pub target: [usize; 4],
    pub census: [usize; 4],
    // A depot that ran out of land.
    full: BTreeMap<EntityId, u64>,
    pub growth: usize,
}

#[derive(Clone, Copy)]
struct Post {
    id: u64,
    field: Option<EntityId>,
    at: TileCoord,
    good: usize,
    walk: i32,
    places: i32,
}

impl Work {
    pub fn result(&mut self, sequence: u64, verdict: CommandResult, now: u64) {
        let Some(id) = self.pending.remove(&sequence) else { return };
        if verdict == CommandResult::Accepted {
            self.delay.remove(&id);
        } else {
            self.hires.remove(&id);
            let d = self.delay.entry(id).or_default();
            d.1 += 1;
            d.0 = now + if d.1 <= 2 { 2 } else { (d.1 as u64 * 3).min(60) };
        }
    }
}

impl Ai {
    // During growth the office's unplanned camps delay the age and towns.
    // Let the steward take idle hands again in a large, scattered kingdom.
    pub fn office(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        self.work.growth = self.work.growth.max(v.count);
        let direct = self.work.growth < 260;
        if !self.due("office", v.now, if direct { 8 } else { 22 }) {
            return;
        }
        let s = v.eco.stockpile();
        for b in v.b.iter().filter(|b| b.kind() == B::TownCenter) {
            for g in b.garrison().iter().filter(|g| g.kind == U::Steward) {
                if direct {
                    self.send(
                        o,
                        Order::Ungarrison {
                            building: b.id(),
                            unit: Some(g.id),
                        },
                        "office",
                        NONE,
                        0,
                    );
                } else {
                    let weights = if s.wood > 1600 {
                        [74, 4, 20, 2]
                    } else if s.wood < 180 {
                        [49, 32, 15, 4]
                    } else if s.gold > 1500 {
                        [64, 26, 6, 4]
                    } else {
                        [56, 22, 18, 4]
                    };
                    if g
                        .steward
                        .as_ref()
                        .is_none_or(|r| r.weights != weights || r.training)
                    {
                        self.send(
                            o,
                            Order::StewardSettings {
                                unit: g.id,
                                weights,
                                cap: 100,
                                training: false,
                            },
                            "delegate",
                            NONE,
                            0,
                        );
                    }
                }
            }
        }
        if !direct {
            for u in v.w.my_units(Some(U::Steward)).iter().filter(|u| u.idle()).take(3) {
                if let Some(b) = v
                    .b
                    .iter()
                    .filter(|b| {
                        b.complete() && b.kind() == B::TownCenter
                            && !b.garrison().iter().any(|g| g.kind == U::Steward)
                    })
                    .min_by_key(|b| distance_squared(u.tile(), b.center()))
                {
                    self.send(
                        o,
                        Order::Garrison {
                            unit: u.id(),
                            building: b.id(),
                        },
                        "delegate",
                        NONE,
                        0,
                    );
                }
            }
        }
    }

    /// The budget in worker equivalents. Use the actual age price (including
    /// diffusion) to size the mining party. At Castle, new fields take over
    /// from berries and hunters, so growers need a wood allowance too.
    pub fn quotas(&mut self, v: &View<'_>) {
        let n = v.v.len();
        let s = v.eco.stockpile();
        let mut jobs = [0; 4];
        for u in &v.v {
            if let Some(i) = employed(u) {
                jobs[i] += 1;
            }
        }
        self.work.census = jobs;
        let mut gold = 0;
        let mut stone = 0;
        let mut wood;
        let castle = v.castle();
        let advancing = v.studying(Tech::CastleAge);
        if !castle && !advancing {
            if v.age == Age::Feudal || v.studying(Tech::FeudalAge) || n >= 23 {
                let need = v.tech_cost(Tech::CastleAge).gold;
                gold = if s.gold >= need + 15 {
                    0
                } else if v.age == Age::Dark {
                    3
                } else if s.gold + 65 < need {
                    5
                } else {
                    3
                };
            }
            wood = if self.town.boxed && s.food > 200 {
                n * 2 / 3
            } else if n <= 5 {
                usize::from(n >= 5)
            } else if n <= 8 {
                2
            } else if v.age == Age::Dark && !v.studying(Tech::FeudalAge) {
                if s.wood > 230 { n / 5 } else { (n * 33 / 100).max(3) }
            } else if v.total(B::Blacksmith) == 0 && s.wood < 320 {
                n * 43 / 100
            } else if s.wood < 165 {
                n / 3
            } else {
                n / 4
            };
        } else {
            let mine = self.land.gold_room;
            let short = self.lumber_short(v);
            let share = if s.gold > 2300 {
                5
            } else if short && s.gold < 500 {
                34
            } else if s.gold > 1500 {
                10
            } else if v.age == Age::Castle && n >= 44 && s.gold < 825 {
                28
            } else if s.gold > 900 {
                12
            } else if s.wood > 1500 {
                31
            } else if n >= 110 {
                27
            } else if n < 50 {
                19
            } else {
                20
            };
            gold = (n * share / 100).min(mine.max(4));
            let keep=n>=54 && v.total(B::Castle)==0 && v.can(B::Castle) && !short;
            let reserve = if keep || n>=155 { 805 } else { 320 };
            if s.stone < reserve && (castle || s.stone < 100)
                && (self.land.stone_room > 0 || s.stone < 150)
            {
                stone = if s.stone < 160 { (n / 12).max(3) } else { (n / 23).max(2) };
                if keep { stone=stone.max(n/13+1); }
                stone = stone.min(self.land.stone_room.max(3));
            }
            let timber = if s.wood > 2200 {
                4
            } else if s.wood > 1100 {
                12
            } else if s.wood > 550 && !advancing {
                20
            } else if advancing || n < 55 {
                39
            } else if n < 110 {
                31
            } else if s.wood < 140 {
                33
            } else {
                28
            };
            // Food that only piles up beside an empty wood store is work done at the wrong place:
            // towns, fields, Houses and schools all wait for the same planks.
            let glut = if n >= 130 || s.wood >= 110 || short { 0 }
                else if s.food >= 520 { 14 }
                else if s.food >= 280 { 9 }
                else { 0 };
            wood = n * (timber + glut) / 100;
        }
        // A staffed farm won't give its farmer up to fetch wood.
        // Look ahead at the wood bill before all the dark-age food
        // workers have settled on fields. Use fresh workers to catch
        // up and ease off again as soon as the buildings are paid.
        if n >= 13 && !castle && !self.town.boxed {
            let mills = usize::from(v.total(B::Mill) == 0) * 100;
            let market = usize::from(v.total(B::Market) == 0 && v.can(B::Market)) * 175;
            let smith = usize::from(v.total(B::Blacksmith) == 0 && v.can(B::Blacksmith)) * 150;
            let roofs = 25 * (1 + (26_usize.saturating_sub(n)) / 5);
            let needed = mills + market + smith + roofs;
            let income = v.eco.state.recent_deliveries;
            let good = income[0] as usize >= n * 8 || s.food >= 320;
            if advancing {
                if good && s.wood < 320 && v.towns.len() == 1 {
                    wood = wood.max(n * 47 / 100);
                }
            } else if v.age == Age::Feudal && smith == 0 && market == 0 {
                let rich = s.food > 610 || income[0] > 275;
                wood = if rich && s.wood < 215 { n * 36 / 100 } else { n / 4 };
            } else if good && (s.wood as usize) + (income[1] as usize) < needed {
                let fraction = if v.studying(Tech::FeudalAge) || v.age == Age::Feudal { 50 }
                    else if n >= 16 { 39 } else { 34 };
                wood = wood.max(n * fraction / 100);
            }
        }
        if n >= 14 && self.lumber_short(v) {
            // Keep a few cutters looking beyond camp range, but no
            // productive miners should leave to look for phantom trees.
            if v.total(B::Market) == 0 && v.can(B::Market) && !castle {
                // Prices are irrelevant until this market exists. Let
                // woodcutters go beyond the measured stock at our camps.
                if v.age == Age::Feudal && s.food > 625 && s.wood < 175 {
                    wood = wood.max(n / 2);
                }
            } else {
                wood = wood.min(self.timber.places + 2 + n / 30).max(1);
            }
            if v.age != Age::Dark && v.total(B::Market) > 0 {
                let miners = if s.gold > 660 { n / 6 } else { n * 2 / 5 };
                gold = if self.treeless(v) {
                    // A saturated mine rejects every sixth worker. Its
                    // five working miners still need a gold budget.
                    (n / 2).max(jobs[GOLD]).min(n * 2 / 3)
                } else {
                    gold.max(miners.min(self.land.gold_room.max(4)))
                };
                if v.castle() && s.stone < 600 {
                    stone = stone.max((n / 9).min(self.land.stone_room));
                }
            }
        }
        if !castle && n >= 14 && self.timber_limit(v) <= 58
            && v.total(B::Market) > 0 && self.timber.stock < 155 {
            wood = wood.min(self.timber.places.min(2));
            if s.gold < 340 {
                gold = gold.max((n * 43 / 100).min(self.mines.seats.max(5)));
            }
        }
        // A dry settlement needs a permanent core of farmers.
        // Adjust the demand for gold before balancing the jobs. More
        // miners cannot replace the last crop once wood itself is dear.
        if castle && self.treeless(v) && s.food<500 {
            let farmers=(n*36/100).min(v.total(B::Farm)+3);
            gold=gold.min(n.saturating_sub(farmers+wood+stone)).max(4);
        }
        let food = n.saturating_sub(wood + gold + stone);
        self.work.target = [food, wood, gold, stone];
        if self.due("employment", v.now, if v.now < 1500 { 60 } else { 300 }) {
            eprintln!(
                "{} jobs {:?} want {:?} idle {} crops {} mills {} stock {:?} in {:?}", v
                .now, jobs, self.work.target, v.v.iter().filter(| u | u.idle()).count(),
                v.done(B::Farm), v.done(B::Mill), s, v.eco.state.recent_deliveries
            );
        }
    }

    // One forward survey for each drop. A distant node with a camp is
    // preferred to a nearer one whose whole yield must be carried home.
    fn offers(&mut self, v: &View<'_>) {
        let n = v.count;
        let mut posts = Vec::new();
        let mut found = [false; 4];
        for b in v.b.iter().filter(|b| b.complete()) {
            let at = b.center();
            let kinds: &[R] = match b.kind() {
                B::TownCenter => &[R::Gold, R::Wood, R::Stone, R::Food],
                B::Mill => &[R::Food],
                B::LumberCamp => &[R::Wood],
                B::MiningCamp => &[R::Gold, R::Stone],
                _ => continue,
            };
            for &kind in kinds {
                let k = resource(kind);
                let reach = if b.kind() == B::TownCenter && n < 45 {
                    17
                } else if k == WOOD {
                    12
                } else {
                    9
                };
                let mut nodes = v.w.resources_in(Some(kind), around(at, reach));
                nodes
                    .retain(|p| {
                        p.remaining > 0 && !v.w.known_water(p.tile)
                            && !self.banned(NODE, p.id)
                    });
                nodes.sort_unstable_by_key(|p| (distance_squared(at, p.tile), p.id));
                for p in nodes.into_iter().take(if k == WOOD { 18 } else { 8 }) {
                    let distance = (gap(p.tile, at) as i32 - b.kind().side() / 2 - 1)
                        .max(0);
                    if distance > reach || k == FOOD && distance > 10 {
                        continue;
                    }
                    if self
                        .losses
                        .iter()
                        .rev()
                        .take(20)
                        .any(|(_, t)| near(*t, p.tile, 7))
                        || v
                            .foes
                            .iter()
                            .take(50)
                            .any(|f| self.armed(v, f) && near(f.tile(), p.tile, 8))
                    {
                        continue;
                    }
                    let fog = v.w.visibility(p.tile) != Visibility::Visible;
                    let detour = self.detour(p.tile);
                    let walk = distance + if fog { 3 } else { 0 }
                        + if b.kind() == B::TownCenter { detour } else { detour.min(3) };
                    posts
                        .push(Post {
                            id: p.id,
                            field: None,
                            at: p.tile,
                            good: k,
                            walk,
                            places: if k == WOOD { 2 } else { 5 },
                        });
                    found[k] = true;
                }
            }
        }
        let limit = self.timber_limit(v);
        let thin = self.treeless(v);
        let timber = posts.iter().filter(|p| p.good == WOOD).count();
        let idle = v.v.iter().filter(|u| u.idle()).take(50).count();
        let unemployed = thin && idle>=6 || idle>=12 && v.castle();
        let need_market = v.age == Age::Feudal && v.total(B::Market) == 0
            && v.can(B::Market);
        let local: std::collections::BTreeSet<_> = posts.iter().map(|p| p.id).collect();
        for (kind, k) in [(R::Wood, WOOD), (R::Gold, GOLD), (R::Stone, STONE)] {
            if k == WOOD && timber >= 4 + n / 14 {
                continue;
            }
            if k == GOLD && (n < 15 || found[k] && !unemployed && (idle<8 || self.work.census[GOLD] >= n / 4)) {
                continue;
            }
            if k == STONE && (!unemployed || v.eco.stockpile().stone >= 530) {
                continue;
            }
            let at = v
                .towns
                .get((v.now / 14) as usize % v.towns.len().max(1))
                .copied()
                .unwrap_or(v.home);
            let reach = if unemployed && idle >= 24 {
                177
            } else if need_market && k == WOOD {
                95
            } else if thin {
                115
            } else if n < 15 {
                40
            } else {
                77
            };
            let mut spare = v.w.resources_in(Some(kind), around(at, reach));
            spare
                .retain(|p| {
                    !self.banned(NODE, p.id) && p.remaining > 8 && !local.contains(&p.id)
                });
            let rank = |p: &aoe_sdk::ResourceNode| (
                n > 70 && v.w.visibility(p.tile) != Visibility::Visible,
                distance_squared(at, p.tile),
                p.id,
            );
            if spare.len() > 30 {
                spare.select_nth_unstable_by_key(30, rank);
                spare.truncate(30);
            }
            for p in spare {
                if self.covered(p.tile, 14) || (!unemployed && self.abroad(p.tile, 8))
                    || self.losses.iter().rev().take(12).any(|l| near(l.1, p.tile, 11))
                    || v
                        .foes
                        .iter()
                        .take(65)
                        .any(|f| self.armed(v, f) && near(f.tile(), p.tile, 10))
                {
                    continue;
                }
                let near = v.hold(p.tile);
                let walk = gap(p.tile, near) as i32;
                if k == WOOD && walk > limit && !unemployed { continue; }
                if walk > 40 && !v.reach(near, p.tile) {
                    continue;
                }
                posts
                    .push(Post {
                        id: p.id,
                        field: None,
                        at: p.tile,
                        good: k,
                        walk,
                        places: if unemployed && k == GOLD { 5 } else { 3 },
                    });
            }
        }

        posts.sort_unstable_by_key(|p| (p.id, p.walk));
        posts.dedup_by_key(|p| p.id);
        self.work.scan = posts;
    }

    /// A growing field has no 'occupied' bit in the player's view. Changes in
    /// the remaining crop identify productive fields, even while the farmer
    /// is dropping food. Try stalled fields again after a grace period.
    fn crops(&mut self, v: &View<'_>, posts: &mut Vec<Post>) {
        if self.due("clean crops", v.now, 90) {
            self.work.fields.retain(|id, _| v.w.building(*id).is_some_and(|b| b.mine));
        }
        let mut farmers: Vec<_> = v
            .v
            .iter()
            .filter(|u| u.state.task == Task::Farming)
            .map(Unit::tile)
            .collect();
        farmers.sort_unstable_by_key(|t| t.x);
        for b in v.b.iter().filter(|b| b.kind() == B::Farm && b.complete()) {
            let id = b.id();
            let remaining = b.state.food_remaining.unwrap_or(0);
            let (last, until) = self
                .work
                .fields
                .entry(id)
                .or_insert((remaining, v.now + 20));
            if remaining == 0 {
                continue;
            }
            if remaining != *last {
                *until = v.now + if v.count >= 95 { 38 } else { 24 };
                *last = remaining;
            }
            if *until > v.now {
                continue;
            }
            let area = b.footprint();
            let start = farmers.partition_point(|t| t.x < area.min.x);
            if farmers[start..].iter().take_while(|t| t.x < area.max.x).any(|at| area.contains(*at)) {
                *until = v.now + 18;
                continue;
            }
            if !self.banned(FOE, u64::from(id.0))
                && !v
                    .foes
                    .iter()
                    .take(50)
                    .any(|e| self.armed(v, e) && near(e.tile(), b.center(), 8))
            {
                posts
                    .push(Post {
                        id: 0,
                        field: Some(id),
                        at: b.center(),
                        good: FOOD,
                        walk: -3,
                        places: 1,
                    });
            }
        }
    }

    pub fn dispatch(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let now = v.now;
        let n = v.v.len();
        if self.due("staff review", now, 50) {
            self.work.hires.retain(|_, (_, t)| *t > now);
            self.work.delay.retain(|_, (t, _)| *t + 120 > now);
        }
        let mut jobs = self.work.census;
        let want = self.work.target;
        let shift = self
            .due("rebalance", now, if n < 36 { 6 } else if n < 110 { 12 } else { 20 });
        let mut pool = Vec::new();
        for u in &v.v {
            let job = employed(u);
            if o.busy.contains(&u.id())
                || matches!(u.state.task, Task::Building | Task::Seeding)
            {
                if let Some(k) = job {
                    jobs[k] = jobs[k].saturating_sub(1);
                }
                continue;
            }
            if self.work.delay.get(&u.id()).is_some_and(|d| d.0 > now) {
                continue;
            }
            if u.idle()
                || (job.is_none() && !u.state.moving && !u.state.planning
                    && u.state.task == Task::Carrying)
            {
                pool.push((0, u, None));
            } else if shift && let Some(k) = job && jobs[k] > want[k] + 1
                && u.state.carried.is_none_or(|c| c.amount <= 1)
                && u.state.hunt_target.is_none() && u.state.task != Task::Farming
                && self.work.hires.get(&u.id()).is_none_or(|(_, t)| *t <= now)
            {
                pool.push((1, u, Some(k)));
            }
        }
        if pool.is_empty() {
            return;
        }
        if self.due("resources", now, if n < 75 { 6 } else { 14 }) {
            self.offers(v);
        }
        let mut posts = self.work.scan.clone();
        let mut crowd = self.mines.occupied(v);
        for (&unit,&(id,t)) in &self.work.hires {
            if t>now && !self.mines.booked(unit) {
                *crowd.entry(id).or_insert(0) += 1;
            }
        }
        for p in &mut posts {
            if let Some(hired) = crowd.get(&p.id) {
                p.places -= *hired;
            }
            // Until the first order succeeds, a distant mine may be
            // exhausted. A single worker can check it for the rest.
            if self.strikes.contains_key(&(NODE, p.id))
                || (p.walk > 18 && v.w.visibility(p.at) != Visibility::Visible
                    && !crowd.contains_key(&p.id))
            {
                p.places = p.places.min(1);
            }
        }
        posts.retain(|p| p.places > 0 && !self.banned(NODE, p.id));
        self.crops(v, &mut posts);
        if posts.is_empty() || pool.is_empty() {
            return;
        }
        let mut moved = 0;
        let mut sent = 0;
        pool.sort_by_key(|(idle, u, _)| (
            *idle,
            self.work.delay.get(&u.id()).map_or(0, |x| x.1),
            u.id(),
        ));
        if pool.len() > 80 {
            let at = (now as usize * 23) % pool.len().max(1);
            pool.rotate_left(at);
            pool.truncate(80);
        }
        let mut choices = Vec::with_capacity(posts.len());
        for (_, u, old) in pool {
            if sent >= 14 + n.min(350) / 20 || o.sent >= 57 {
                break;
            }
            if let Some(k) = old {
                if moved >= 1 + n / 76 || jobs[k] <= want[k] + 1 {
                    continue;
                }
            }
            let urge: [i32; 4] = std::array::from_fn(|k| {
                let diff = want[k] as i32 - jobs[k] as i32;
                let norm = diff * 90 / (want[k] as i32 + 3);
                let extra = if k == WOOD && jobs[k] < want[k] {
                    if v.age == Age::Feudal && v.total(B::Market) == 0 { 44 } else { 16 }
                } else if k == GOLD && diff > 0 {
                    19
                } else if k == STONE && diff > 0 && v.eco.stockpile().stone < 100 {
                    24
                } else {
                    0
                };
                norm.clamp(-90, 90) + extra
                    + if diff > 0 { 32 } else if want[k] == 0 { -100 } else { 0 }
            });
            choices.clear();
            let at = u.tile();
            for (i, p) in posts.iter().enumerate() {
                let k = p.good;
                if p.places <= 0 || old == Some(k) || old.is_some() && jobs[k] >= want[k]
                {
                    continue;
                }
                if k == STONE && jobs[k] >= want[k]
                    && (old.is_some() || !v.castle() || v.eco.stockpile().stone > 1350)
                {
                    continue;
                }
                if !v.castle() && k == GOLD && (want[k] == 0 || jobs[k] >= want[k] + 1)
                    && (n < 14 || old.is_some())
                {
                    continue;
                }
                let dx = (u.tile().x - p.at.x).abs();
                let dy = (u.tile().y - p.at.y).abs();
                let walk = dx.max(dy) + dx.min(dy) * 3 / 8;
                // An idle hand need not cross the whole realm just
                // to improve one resource quota by one worker.
                let trip = if old.is_none() && k==GOLD && p.walk<=6 && jobs[k]<want[k] && walk<80 {
                    walk + (walk-18).max(0)
                } else if n < 35 {
                    walk
                } else {
                    walk + (walk - 9).max(0) * 2 + (walk - 24).max(0) * 3
                };
                let cost = trip + 6 * p.walk - urge[k]
                    - if p.field.is_some() && jobs[FOOD]<want[FOOD] {34}else{0}
                    + if p.places == 1 && p.field.is_none() { 6 } else { 0 };
                if old.is_none() || walk <= 45 {
                    choices.push((cost, i));
                }
            }
            // Navigation is costlier than the ranking itself, particularly
            // when a resource is across an inlet. Test the best offer first.
            let Some(&(_, first)) = choices.iter().min() else { continue };
            let i = if v.reach(at, posts[first].at) {
                first
            } else {
                if n >= 150 && choices.len() > 20 {
                    choices.select_nth_unstable(20);
                    choices.truncate(20);
                }
                choices.sort_unstable();
                let Some(&(_, i)) = choices.iter().skip(1)
                    .find(|&&(_, i)| v.reach(at, posts[i].at)) else { continue };
                i
            };
            let p = &mut posts[i];
            let unit = u.id();
            if let Some(farm) = p.field {
                self.work
                    .fields
                    .insert(
                        farm,
                        (
                            v
                                .w
                                .building(farm)
                                .and_then(|b| b.state.food_remaining)
                                .unwrap_or(0),
                            now + 48,
                        ),
                    );
                self.send(
                    o,
                    Order::Farm { unit, farm },
                    "cropland",
                    FOE,
                    u64::from(farm.0),
                );
            } else {
                if p.good == GOLD {
                    self.mines.promise_job(unit,p.id,now);
                    self.work.hires.insert(unit,(p.id,now+45));
                }else{
                    self.mines.cancel(unit);
                    self.work.hires.insert(unit,(p.id,now+43));
                }
                self.send(
                    o,
                    Order::Gather {
                        unit,
                        resource: p.id,
                    },
                    "hire",
                    NODE,
                    p.id,
                );
            }
            if let Some(&seq) = self.asked.keys().next_back() {
                self.work.pending.insert(seq, unit);
            }
            o.busy.insert(unit);
            if let Some(k) = old {
                jobs[k] = jobs[k].saturating_sub(1);
                moved += 1;
            }
            jobs[p.good] += 1;
            p.places -= 1;
            sent += 1;
        }
    }

    /// Keep a small pool of paid seeds, proportional to how many crops
    /// might end in the next minute, not to the total number of growers.
    pub fn renew(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.b.iter().all(|b| b.kind() != B::Farm) {
            return;
        }
        let soon = v
            .b
            .iter()
            .filter(|b| {
                b.kind() == B::Farm && b.complete()
                    && b
                        .state
                        .food_remaining
                        .is_some_and(|x| x <= if v.count < 60 { 10 } else { 18 })
            })
            .count();
        let held: usize = v.b.iter().map(|b| b.state.farm_reseeds as usize).sum();
        let mut demand = soon.min(2 + v.count / 45).saturating_sub(held).min(5);
        if demand == 0 {
            return;
        }
        let cost = v.building_cost(B::Farm);
        if let Some(b) = v
            .b
            .iter()
            .find(|b| b.kind() == B::Mill && b.complete() && b.state.farm_reseeds < 85)
        {
            while demand > 0 && o.pay(cost) {
                self.send(
                    o,
                    Order::FarmReseed {
                        building: b.id(),
                        add: true,
                    },
                    "renew",
                    NONE,
                    0,
                );
                demand -= 1;
                if o.sent > 42 {
                    break;
                }
            }
        }
    }

    /// Site search is over top-left corners. Centre it on the depot
    /// minus half a plot to avoid a bias towards the south-east.
    fn plot(&self, v: &View<'_>, at: TileCoord, r: i32) -> Option<TileCoord> {
        let w = B::Farm.side();
        let h = B::Farm.depth();
        let center = TileCoord::new(at.x - w / 2, at.y - h / 2);
        let mut avoid = Vec::new();
        for _ in 0..8 {
            let site = v.w.find_build_site(B::Farm, center, r, 0, &avoid)?;
            if self.detour(site) > 8 || self.banned(SITE, key(site))
                || self
                    .land
                    .pending
                    .iter()
                    .any(|(b, t)| {
                        site.x < t.x + b.side() && site.x + w > t.x
                            && site.y < t.y + b.depth() && site.y + h > t.y
                    }) || !v.approach(site) || v.w.known_water(site)
            {
                avoid.push(site);
            } else {
                return Some(site);
            }
        }
        None
    }

    /// Compare real plots by length of delivery and proximity of a
    /// worker we can spare. Place the next mill beside a proven clearing.
    pub fn field(&mut self, v: &View<'_>, o: &mut Out<'_>) -> bool {
        let n = v.count;
        let price = v.building_cost(B::Farm);
        let open = v.total(B::Farm) - v.done(B::Farm);
        if v.done(B::Mill) == 0 || open >= 3 + n / 20 || !o.has(price) || !v.can(B::Farm)
            || self.banned(super::KIND, B::Farm as u64)
        {
            return false;
        }
        let hands: Vec<_> = v
            .v
            .iter()
            .filter(|u| {
                !o.busy.contains(&u.id())
                    && !matches!(
                        u.state.task, Task::Seeding | Task::Farming | Task::Building
                    )
            })
            .map(|u| (
                u.tile(),
                if u.idle() { 0 } else if employed(u) == Some(FOOD) { 180 } else { 60 },
            ))
            .collect();
        if hands.is_empty() {
            return false;
        }
        let mut drops: Vec<_> = v
            .b
            .iter()
            .rev()
            .filter(|b| b.complete() && matches!(b.kind(), B::Mill | B::TownCenter))
            .filter(|b| self.work.full.get(&b.id()).is_none_or(|t| *t <= v.now))
            .take(20)
            .map(|b| {
                let d = hands
                    .iter()
                    .map(|(p, extra)| distance_squared(*p, b.center()) + extra)
                    .min()
                    .unwrap_or(2000);
                (d, b)
            })
            .collect();
        drops.sort_unstable_by_key(|(d, b)| (*d, b.id()));
        let mut best = None;
        let r = if n < 28 { 10 } else if n < 75 { 7 } else { 6 };
        for (cost, drop) in drops.iter().take(if n > 160 { 3 } else { 6 }) {
            if best.is_some_and(|(score, _)| score <= *cost) { break; }
            let at = drop.center();
            if let Some(origin) = self.plot(v, at, r) {
                let middle = TileCoord::new(
                    origin.x + B::Farm.side() / 2,
                    origin.y + B::Farm.depth() / 2,
                );
                let walk = (gap(at, middle) - f64::from(drop.kind().side()) / 2.)
                    .max(0.);
                let rank = *cost + (walk * walk * 15.) as i64;
                if best.is_none_or(|(x, _)| x > rank) {
                    best = Some((rank, origin));
                }
            } else {
                self.work.full.insert(drop.id(), v.now + if n > 60 { 120 } else { 38 });
            }
        }
        if let Some((_, origin)) = best {
            return self.break_ground(v, o, B::Farm, origin, 1);
        }
        let mills = v.total(B::Mill);
        let farms = v.total(B::Farm);
        if mills == v.done(B::Mill) && (n >= 25 || v.eco.stockpile().wood > 480)
            && mills < 2 + farms / 5 && v.total(B::TownCenter) > 0
            && self.due("clearing", v.now, 6)
        {
            let towns = v.towns.len().max(1);
            let start = (v.now / 6) as usize;
            const DIR: [(i32, i32); 8] = [
                (1, 0),
                (0, 1),
                (-1, 0),
                (0, -1),
                (-1, 1),
                (1, -1),
                (-1, -1),
                (1, 1),
            ];
            for i in 0..6 {
                let t = v.towns.get((start + i) % towns).copied().unwrap_or(v.home);
                let (x, y) = DIR[(start / towns + i * 3) % 8];
                let aim = TileCoord::new(t.x + x * 14, t.y + y * 14);
                let Some(origin) = self.plot(v, aim, 11) else { continue };
                let side = TileCoord::new(origin.x - 2, origin.y + 2);
                if v
                    .b
                    .iter()
                    .any(|b| {
                        matches!(b.kind(), B::Mill | B::TownCenter)
                            && near(side, b.center(), 7)
                    }) || self.covered(side, 17)
                {
                    continue;
                }
                return self.build(v, o, B::Mill, side, 5, 1);
            }
        }
        // Even a long trip beats a food stall where precious little fits.
        if let Some(drop) = v
            .b
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::Mill | B::TownCenter))
            .nth((v.now / 4) as usize % (v.done(B::Mill) + v.towns.len()).max(1))
            && let Some(origin) = self.plot(v, drop.center(), 17)
        {
            return self.break_ground(v, o, B::Farm, origin, 1);
        }
        self.ban(super::KIND, B::Farm as u64, v.now + 6);
        false
    }

    /// The nearest tree is commonly just one tree beside the Town
    /// Center. Invest the first camp at a stand with a long useful life.
    pub fn first_camp(&mut self, v: &View<'_>, o: &mut Out<'_>, kind: R) {
        let building = match kind {
            R::Wood => B::LumberCamp,
            R::Food => B::Mill,
            _ => B::MiningCamp,
        };
        if !o.has(v.building_cost(building)) || !v.can(building)
            || self.banned(super::KIND, building as u64)
        {
            return;
        }
        let mut nodes = v.w.resources_in(Some(kind), around(v.home, 16));
        nodes.retain(|p| !v.w.known_water(p.tile));
        nodes.sort_unstable_by_key(|p| (distance_squared(p.tile, v.home), p.id));
        nodes.truncate(80);
        let mut ranked = Vec::new();
        for p in &nodes {
            let sum: i32 = nodes
                .iter()
                .take(40)
                .map(|q| (6 - gap(p.tile, q.tile) as i32).max(0))
                .sum();
            let d = gap(v.home, p.tile) as i32;
            ranked.push((4 * d - 2 * sum.min(40) + 6 * self.detour(p.tile), p.tile));
        }
        ranked.sort();
        if let Some(at) = ranked
            .iter()
            .map(|r| r.1)
            .find(|at| v.approach(*at))
            .or_else(|| {
                if kind == R::Food {
                    Some(v.home)
                } else {
                    v.w.nearest_resource(kind, v.home).map(|node| node.tile)
                }
            })
        {
            let aim = TileCoord::new(
                at.x - building.side() / 2,
                at.y - building.depth() / 2,
            );
            self.build(v, o, building, aim, 6, 1);
        }
    }
}
