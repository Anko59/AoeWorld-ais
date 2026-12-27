//! One host. It gathers at the front, marches as a body, takes the nearest and weakest neighbour
//! down to the last building, and goes on to the next. Recruits follow in companies.
use super::{Turn, gap, near};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Formation, Order, PlayerId, TileCoord, Unit,
    UnitKind as U, WorldPosition, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

/// The tile `steps` tiles from `from` on the way to `to`.
pub fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let part = (f64::from(steps) / gap(from, to).max(1.0)).min(1.0);
    TileCoord::new(
        from.x + (f64::from(to.x - from.x) * part).round() as i32,
        from.y + (f64::from(to.y - from.y) * part).round() as i32,
    )
}

#[derive(Clone, Copy)]
struct Known {
    owner: PlayerId,
    kind: B,
    at: TileCoord,
}

#[derive(Default, Clone, Copy)]
pub struct Mix {
    pub all: usize,
    pub riders: usize,
    pub bows: usize,
    pub foot: usize,
}

#[derive(Default)]
pub struct War {
    known: BTreeMap<EntityId, Known>,
    /// Enemy soldiers seen: owner, kind, place, tick.
    seen: BTreeMap<EntityId, (PlayerId, U, TileCoord, u64)>,
    host: BTreeSet<EntityId>,
    victim: Option<PlayerId>,
    marching: bool,
    goal: BTreeMap<u8, (TileCoord, u64)>,
    bad: BTreeMap<EntityId, u64>,
    next: u64,
    mix: Mix,
    pub alarm: usize,
    pub fallen: Vec<TileCoord>,
    look: usize,
    rest: u64,
}

impl War {
    pub fn foe_mix(&self) -> Mix {
        self.mix
    }

    pub fn enemy_spots(&self) -> Vec<TileCoord> {
        self.known
            .values()
            .filter(|k| matches!(k.kind, B::TownCenter | B::Castle | B::Barracks))
            .map(|k| k.at)
            .collect()
    }

    pub fn nearest_enemy(&self, home: TileCoord) -> Option<TileCoord> {
        self.known.values().map(|k| k.at).min_by_key(|t| distance_squared(*t, home))
    }

    fn remember(&mut self, turn: &Turn<'_>, mine: &[Unit], enemies: &[Unit]) {
        let now = turn.now;
        let mut visible = BTreeSet::new();
        for b in turn.world.known_enemy_buildings() {
            if matches!(
                b.kind(),
                B::Farm | B::Road | B::Bridge | B::PalisadeWall | B::StoneWall | B::FishTrap
            ) {
                continue;
            }
            visible.insert(b.id());
            if self.bad.get(&b.id()).is_some_and(|t| *t > now + 100 * turn.hz) {
                continue;
            }
            self.known.insert(b.id(), Known { owner: b.owner(), kind: b.kind(), at: b.center() });
        }
        let mut gone = Vec::new();
        self.known.retain(|id, k| {
            let stays = visible.contains(id)
                || (turn.world.building(*id).is_none()
                    && !mine.iter().any(|u| near(u.tile(), k.at, 4)));
            if !stays && k.kind == B::TownCenter {
                gone.push(k.at);
            }
            stays
        });
        self.fallen.extend(gone);
        for e in enemies {
            if e.is_military() && e.kind() != U::Villager {
                self.seen.insert(e.id(), (e.owner(), e.kind(), e.tile(), now));
            }
        }
        let old = 240 * turn.hz;
        self.seen.retain(|_, s| s.3 + old > now);
        let mut mix = Mix::default();
        if let Some(civ) = turn.world.civilisation() {
            for (_, kind, _, _) in self.seen.values() {
                let p = civ
                    .unit_profile(*kind)
                    .map_or_else(|| aoe_sdk::rules::unit_profile(*kind), |p| p);
                if p.siege {
                    continue;
                }
                mix.all += 1;
                if p.range >= 3 {
                    mix.bows += 1;
                } else if matches!(p.line, U::Militia | U::Spearman) {
                    mix.foot += 1;
                } else {
                    mix.riders += 1;
                }
            }
        }
        self.mix = mix;
    }

    fn march(&mut self, turn: &mut Turn<'_>, slot: u8, units: Vec<EntityId>, to: TileCoord) {
        if units.is_empty() {
            return;
        }
        let (w, h) = turn.world.map_size();
        let to = TileCoord::new(to.x.clamp(2, w - 3), to.y.clamp(2, h - 3));
        // A standing order: sent again only when the goal moves or after a while.
        if let Some((old, tick)) = self.goal.get(&slot) {
            if near(*old, to, 4) && turn.now < tick + 8 * turn.hz {
                return;
            }
        }
        self.goal.insert(slot, (to, turn.now));
        turn.orders.send(Order::FormationMove {
            units,
            formation: Formation::Line,
            to,
            queued: false,
            attack_move: true,
        });
    }

    /// Whom to take next: near, little guarded, and already begun.
    fn choose(&self, from: TileCoord) -> Option<PlayerId> {
        let mut near_one: BTreeMap<u16, (PlayerId, f64, usize)> = BTreeMap::new();
        for k in self.known.values() {
            let d = gap(from, k.at);
            let e = near_one.entry(k.owner.0).or_insert((k.owner, d, 0));
            e.1 = e.1.min(d);
            e.2 += 1;
        }
        near_one
            .values()
            .min_by_key(|(p, d, _)| {
                let guard = self.seen.values().filter(|s| s.0 == *p).count();
                let stick = if self.victim == Some(*p) { -60 } else { 0 };
                (*d as i64 + guard as i64 / 2 + stick, p.0)
            })
            .map(|v| v.0)
    }

    pub fn run(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        army: &[Unit],
        mine: &[Building],
        enemies: &[Unit],
    ) {
        if turn.now < self.next {
            return;
        }
        self.next = turn.now + 2 * turn.hz;
        let now = turn.now;
        let all_mine = turn.world.my_units(None);
        self.remember(turn, &all_mine, enemies);
        self.bad.retain(|_, t| *t > now);

        // Who stands at our gates?
        let foes: Vec<&Unit> = enemies
            .iter()
            .filter(|e| e.is_military() && e.kind() != U::Villager)
            .collect();
        let raid: Vec<TileCoord> = foes
            .iter()
            .filter(|e| {
                near(e.tile(), home, 30) || mine.iter().any(|b| near(b.center(), e.tile(), 14))
            })
            .map(|e| e.tile())
            .collect();
        self.alarm = raid.len();

        let live: BTreeSet<EntityId> = army.iter().map(Unit::id).collect();
        self.host.retain(|id| live.contains(id));
        let rams = |u: &&Unit| {
            turn.world
                .civilisation()
                .and_then(|c| c.unit_profile(u.kind()))
                .is_some_and(|p| p.siege)
        };
        let host: Vec<Unit> =
            army.iter().filter(|u| self.host.contains(&u.id())).copied().collect();
        let spare: Vec<Unit> =
            army.iter().filter(|u| !self.host.contains(&u.id())).copied().collect();
        let minute = turn.world.seconds() / 60;

        // Where the reserve waits: before the town, towards the neighbour.
        let post = self.nearest_enemy(home).map_or(home, |e| toward(home, e, 13));

        // The middle of the host: the man with the smallest summed distance, by medians.
        let middle = if host.is_empty() {
            None
        } else {
            let mut xs: Vec<i32> = host.iter().map(|u| u.tile().x).collect();
            let mut ys: Vec<i32> = host.iter().map(|u| u.tile().y).collect();
            xs.sort_unstable();
            ys.sort_unstable();
            let m = TileCoord::new(xs[xs.len() / 2], ys[ys.len() / 2]);
            host.iter().map(Unit::tile).min_by_key(|t| distance_squared(*t, m))
        };

        // A serious raid: everybody who can get there goes to meet it, the host too if it is
        // near or the raid is large.
        let raid_at = raid.iter().copied().min_by_key(|t| distance_squared(*t, home));
        let mut recalled = false;
        if let Some(at) = raid_at {
            let big = raid.len() > 8 && raid.len() * 5 > spare.len() * 4;
            let close = middle.is_some_and(|m| near(m, at, 55));
            if self.marching && (close || (big && raid.len() * 3 > host.len())) {
                recalled = true;
                let ids = host.iter().map(Unit::id).collect();
                self.march(turn, 0, ids, at);
            }
            let ids = spare.iter().map(Unit::id).collect();
            // Outnumbered men wait under the Town Center instead of going out one by one.
            let goal = if spare.len() * 2 < raid.len() && !recalled { home } else { at };
            self.march(turn, 1, ids, goal);
        }

        // Launch and give up.
        let ready = army.len() >= 70
            || (minute >= 38 && army.len() >= 40)
            || (minute >= 60 && army.len() >= 25);
        if !self.marching {
            if ready && now >= self.rest && (raid.len() < army.len() / 5) && !self.known.is_empty() {
                self.marching = true;
                self.host = live.clone();
                self.victim = self.choose(home);
                self.goal.clear();
            }
        } else if host.len() < 14 {
            self.marching = false;
            self.host.clear();
            self.rest = now + 60 * turn.hz;
        }

        if !self.marching {
            if raid_at.is_none() {
                // The last enemy may be unknown: a full army with nothing to hit goes looking.
                let goal = if self.known.is_empty() && army.len() >= 40 {
                    self.search(turn, home)
                } else {
                    post
                };
                let ids = army.iter().map(Unit::id).collect();
                self.march(turn, 1, ids, goal);
            }
            return;
        }

        let Some(middle) = middle else { return };
        // Recruits join in companies, never one by one.
        if raid_at.is_none() && !spare.is_empty() {
            let waiting = spare.iter().filter(|u| near(u.tile(), post, 14)).count();
            let arrived: Vec<EntityId> =
                spare.iter().filter(|u| near(u.tile(), middle, 14)).map(Unit::id).collect();
            self.host.extend(arrived);
            if waiting >= 15 || spare.iter().any(|u| !near(u.tile(), post, 30)) {
                let ids = spare.iter().map(Unit::id).collect();
                self.march(turn, 1, ids, middle);
            } else {
                let ids = spare.iter().map(Unit::id).collect();
                self.march(turn, 1, ids, post);
            }
        }
        if recalled {
            return;
        }

        if self.victim.is_none_or(|v| !self.known.values().any(|k| k.owner == v)) {
            self.victim = self.choose(middle);
            self.goal.remove(&0);
        }
        let ids: Vec<EntityId> = host.iter().map(Unit::id).collect();

        // Enemy soldiers close by come first.
        let near_foes: Vec<&&Unit> = foes.iter().filter(|e| near(e.tile(), middle, 16)).collect();
        if near_foes.len() > 2 {
            // Badly outmatched in the open: go home and fill up.
            if near_foes.len() * 2 > host.len() * 3 && near_foes.len() > 20 {
                self.marching = false;
                self.host.clear();
                self.rest = now + 45 * turn.hz;
                self.march(turn, 0, ids, post);
                return;
            }
            let at = near_foes
                .iter()
                .map(|e| e.tile())
                .min_by_key(|t| distance_squared(*t, middle))
                .unwrap_or(middle);
            let men = host.iter().filter(|u| !rams(u)).map(Unit::id).collect();
            self.march(turn, 0, men, at);
            return;
        }

        let Some(victim) = self.victim else {
            let goal = self.search(turn, middle);
            self.march(turn, 0, ids, goal);
            return;
        };
        // Town Centers first: the conqueror of the last one inherits the realm.
        let target = self
            .known
            .iter()
            .filter(|(id, k)| k.owner == victim && !self.bad.contains_key(id))
            .min_by_key(|(id, k)| {
                let rank = match k.kind {
                    B::TownCenter => 0,
                    B::Castle => 25,
                    B::Barracks | B::Stable | B::ArcheryRange | B::SiegeWorkshop => 15,
                    _ => 30,
                };
                (gap(middle, k.at) as i64 + rank, **id)
            })
            .map(|(id, k)| (*id, k.at));
        let Some((target, at)) = target else {
            self.victim = None;
            return;
        };

        // Keep together: when many trail far behind, the front waits for them.
        let straggling = host.iter().filter(|u| !near(u.tile(), middle, 14)).count();
        if straggling * 3 > host.len() && !near(middle, at, 24) {
            self.march(turn, 0, ids, middle);
            return;
        }

        let visible: Option<Building> =
            turn.world.building(target).filter(|b| b.visible);
        match visible {
            Some(b) if near(middle, at, 16) => {
                let wreckers: Vec<EntityId> = host.iter().filter(|u| rams(u)).map(Unit::id).collect();
                let men: Vec<EntityId> = host.iter().filter(|u| !rams(u)).map(Unit::id).collect();
                let fort = matches!(b.kind(), B::TownCenter | B::Castle);
                if self.goal.get(&2).is_none_or(|g| g.1 + 6 * turn.hz <= now) {
                    self.goal.insert(2, (at, now));
                    if !wreckers.is_empty() {
                        turn.orders.send(Order::AttackSelection { units: wreckers.clone(), target });
                    }
                    // Without rams the men tear it down themselves; with rams they leave the
                    // forts to them unless the army is overwhelming.
                    if !fort || wreckers.len() < 2 || men.len() > 60 {
                        turn.orders.send(Order::AttackSelection { units: men, target });
                    } else {
                        let back = toward(at, middle, 11);
                        self.goal.remove(&0);
                        self.march(turn, 0, men, back);
                    }
                }
            }
            _ => {
                if near(middle, at, 3) && visible.is_none() {
                    self.known.remove(&target);
                }
                // Far goals go in legs, so that a river does not refuse the whole march.
                let leg = if gap(middle, at) > 45.0 { toward(middle, at, 38) } else { at };
                let stuck = self
                    .goal
                    .get(&3)
                    .is_some_and(|g| near(g.0, middle, 3) && g.1 + 90 * turn.hz < now);
                if stuck {
                    self.bad.insert(target, now + 90 * turn.hz);
                    self.goal.remove(&3);
                } else if self.goal.get(&3).is_none_or(|g| !near(g.0, middle, 3)) {
                    self.goal.insert(3, (middle, now));
                }
                let leg = if turn.world.passable(leg) == Some(false) { at } else { leg };
                self.march(turn, 0, ids, leg);
            }
        }
    }

    /// Walk the map in a fixed round of places until something of theirs shows.
    fn search(&mut self, turn: &Turn<'_>, from: TileCoord) -> TileCoord {
        let (w, h) = turn.world.map_size();
        let spots: Vec<TileCoord> = (0..25)
            .map(|i| {
                let j = (i * 7) % 25;
                TileCoord::new(w * (2 * (j % 5) + 1) / 10, h * (2 * (j / 5) + 1) / 10)
            })
            .collect();
        if let Some((at, since)) = self.goal.get(&4) {
            if !near(*at, from, 8) && since + 120 * turn.hz > turn.now {
                return *at;
            }
        }
        for _ in 0..25 {
            self.look += 1;
            let t = spots[self.look % 25];
            if turn.world.passable(t) != Some(false) && !near(t, from, 20) {
                self.goal.insert(4, (t, turn.now));
                return t;
            }
        }
        from
    }
}

#[allow(unused)]
fn unused(_: WorldPosition) {}
