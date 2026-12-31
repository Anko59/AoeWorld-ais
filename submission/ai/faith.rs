//! War by choice. By minute twenty most neighbours have made peace with us, and their men stand
//! somewhere else: at minute forty half of all towns have no soldier within bowshot, and most first
//! Town Centers, with the King in them, have fewer than six. A company may walk through a friend's
//! land without taking an arrow, stand beside his town and count who is there. Only when they are
//! few is the pact broken, and the town is struck in the same breath. Otherwise nothing happened.
//! A broken pact never comes back, so it is broken only for a prize that is as good as taken.
use super::{Ai, Known, NONE, Out, View, fort, gap, near, toward};
use aoe_sdk::{
    BuildingKind as B, DiplomaticStance as Stance, EntityId, Order, PlayerId, TileCoord, TileRect,
    Unit, UnitKind as U, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

/// How many swords go. Twenty bring a town to a quarter of its health in half a minute.
const COMPANY: usize = 56;
const LEAST: usize = 42;
/// So many find room round a Town Center.
const WALL: usize = 24;

#[derive(Clone, Copy)]
struct Seat {
    owner: PlayerId,
    kind: B,
    area: TileRect,
    /// The Town Center he started with: his King mostly sits there, and the realm falls with it.
    first: bool,
}

impl Seat {
    fn at(&self) -> TileCoord {
        super::middle(self.area)
    }
}

#[derive(Default)]
pub struct Faith {
    /// Seats of those we are at peace with, as far as we saw them.
    seats: BTreeMap<EntityId, Seat>,
    /// The roll call of buildings goes on here; ids are handed out in order.
    cursor: u32,
    crest: u32,
    goal: Option<EntityId>,
    company: BTreeSet<EntityId>,
    until: u64,
    /// Seats that were well kept when we looked.
    spared: BTreeMap<EntityId, u64>,
    rest: u64,
    /// There is a friend worth a company: raise it.
    pub wanted: bool,
    /// Where the camera has to stand, and until when: people are shown only round it.
    watch: Option<(TileCoord, u64)>,
    /// Since when it stands there.
    looked: u64,
}

impl Faith {
    /// While the company counts the guards the camera stays there. During the assault it looks home
    /// for a moment every now and then.
    pub fn eye(&self, now: u64) -> Option<TileCoord> {
        let (at, until) = self.watch?;
        (now < until && (self.goal.is_some() || now / 4 % 4 != 0)).then_some(at)
    }
}

impl Ai {
    /// The company is out of everybody else's hands from its departure to the blow.
    pub fn keep_faith(&mut self, v: &mut View<'_>, o: &mut Out<'_>) {
        if !v.castle() || v.count < 45 {
            return;
        }
        self.roll_call(v);
        let mut company = std::mem::take(&mut self.faith.company);
        company.retain(|id| v.w.unit(*id).is_some_and(|u| u.mine && u.alive()));
        if self.faith.goal.is_none() {
            company.clear();
            if self.due("faith", v.now, 6) {
                let prey = self.false_friend(v, None);
                self.faith.wanted = prey.is_some();
                if let Some(id) = prey {
                    company = self.raise_company(v, id);
                }
            }
        }
        if let Some(id) = self.faith.goal {
            let men: Vec<Unit> =
                v.men.iter().filter(|u| company.contains(&u.id())).copied().collect();
            if !self.walk_in(v, o, id, &men) {
                self.faith.goal = None;
                company.clear();
            }
        }
        v.men.retain(|u| !company.contains(&u.id()));
        self.faith.company = company;
    }

    /// Which seats our friends have. The kit lists only the buildings of enemies; a friend's can be
    /// asked for one by one, and what the fog hides stays hidden there too.
    fn roll_call(&mut self, v: &View<'_>) {
        let newest = v
            .b
            .iter()
            .map(|b| b.id().0)
            .chain(v.men.iter().chain(&v.v).chain(&v.foes).map(|u| u.id().0))
            .filter(|id| *id < 1 << 30)
            .max()
            .unwrap_or(0);
        self.faith.crest = self.faith.crest.max(newest);
        let Some(pacts) = v.w.diplomacy() else { return };
        let from = self.faith.cursor;
        if from == 0 && !self.due("roll call", v.now, 24) {
            return;
        }
        let to = from.saturating_add(2500);
        for id in (from..to).map(EntityId) {
            let Some(b) = v.w.building(id) else { continue };
            if b.mine || !b.complete() || !matches!(b.kind(), B::TownCenter | B::Castle) {
                continue;
            }
            let owner = b.owner();
            if pacts.stance(owner) != Stance::Ally {
                continue;
            }
            let first = b.kind() == B::TownCenter && id.0 <= 3 + u32::from(owner.0) * 23;
            let seat = Seat { owner, kind: b.kind(), area: b.footprint(), first };
            self.faith.seats.insert(id, seat);
        }
        self.faith.cursor = if to > self.faith.crest { 0 } else { to };
        if self.faith.cursor == 0 {
            self.faith.seats.retain(|id, s| {
                pacts.stance(s.owner) == Stance::Ally
                    && v.w.building(*id).is_some_and(|b| b.owner() == s.owner)
            });
        }
    }

    /// The best seat of a friend within a march, or nobody. A company that is abroad already looks
    /// round from where it stands.
    fn false_friend(&mut self, v: &View<'_>, abroad: Option<TileCoord>) -> Option<EntityId> {
        let now = v.now;
        self.faith.spared.retain(|_, t| *t > now);
        if now < 1700 || now < self.faith.rest || self.war.danger() > 4.0 || !self.drilled(v) {
            return None;
        }
        let pacts = v.w.diplomacy()?;
        let mut best: Option<(i64, EntityId)> = None;
        for (id, s) in &self.faith.seats {
            if s.kind != B::TownCenter
                || self.faith.spared.contains_key(id)
                || pacts.stance(s.owner) != Stance::Ally
                || pacts.truce_seconds(s.owner) > 0
            {
                continue;
            }
            let at = s.at();
            let camp = abroad.unwrap_or_else(|| v.hold(at));
            let way = gap(camp, at) as i64;
            // Under a Castle the swords bleed before the town falls.
            if way > if abroad.is_some() { 90 } else { 165 }
                || self.faith.seats.values().any(|c| c.kind == B::Castle && near(c.at(), at, 15))
            {
                continue;
            }
            let score = way - if s.first { 90 } else { 0 };
            if best.is_none_or(|b| (score, *id) < b) && v.walk(camp, self.standable(v, at)) {
                best = Some((score, *id));
            }
        }
        best.map(|b| b.1)
    }

    /// Swords and riders from the towns, healthy ones, never the last at home.
    fn raise_company(&mut self, v: &View<'_>, id: EntityId) -> BTreeSet<EntityId> {
        let Some(at) = self.faith.seats.get(&id).map(Seat::at) else { return BTreeSet::new() };
        let mut pool: Vec<(i64, EntityId)> = v
            .men
            .iter()
            .filter(|u| {
                let t = self.of(u.kind());
                !t.siege && !t.ranged && !t.spear && u.kind() != U::Monk
                    && !super::battery::bolt(u.kind())
                    && u.health() > 0.6
                    && !self.war.marches(u.id())
                    && v.towns.iter().any(|t| near(*t, u.tile(), 40))
            })
            .map(|u| (gap(u.tile(), at) as i64, u.id()))
            .collect();
        pool.sort_unstable();
        // Whoever has to come from the far end of the realm would hold up the rest.
        let reach = pool.first().map_or(0, |p| p.0) + 75;
        pool.retain(|p| p.0 <= reach);
        if pool.len() < LEAST + 2 {
            return BTreeSet::new();
        }
        let size = (pool.len() - 2).min(COMPANY.max(pool.len() * 3 / 4)).min(70);
        let men: BTreeSet<EntityId> = pool.into_iter().take(size).map(|p| p.1).collect();
        eprintln!("{}s {} men visit the friend at {at:?}", v.now, men.len());
        self.faith.goal = Some(id);
        self.faith.until = v.now + 110 + gap(v.hold(at), at) as u64 * 2;
        men
    }

    /// One step of the visit. False when it is over, with or without a blow.
    fn walk_in(&mut self, v: &View<'_>, o: &mut Out<'_>, id: EntityId, men: &[Unit]) -> bool {
        let now = v.now;
        let Some(seat) = self.faith.seats.get(&id).copied() else { return false };
        let Some(pacts) = v.w.diplomacy() else { return false };
        let friend = pacts.stance(seat.owner) == Stance::Ally;
        let ours = self.worth(men);
        if men.len() < LEAST * 3 / 4
            || now > self.faith.until
            || !friend
            || pacts.truce_seconds(seat.owner) > 0
            || self.war.danger() > (v.men.len() - men.len()) as f64 + 8.0
        {
            eprintln!("{now}s the visit ends, {} men, friend {friend}", men.len());
            self.faith.spared.insert(id, now + 240);
            return false;
        }
        let at = seat.at();
        let here = men.iter().filter(|u| near(u.tile(), at, 11)).count();
        if here * 5 < men.len() * 4 {
            let from = men.iter().map(Unit::tile).min_by_key(|t| (gap(*t, at) as i64, *t));
            let gate = self.standable(v, toward(at, from.unwrap_or(v.home), 5));
            let all: Vec<&Unit> = men.iter().collect();
            self.march(o, now, &all, gate, 5, true);
            return true;
        }
        // Everybody is there: who else is? Nobody is shown before the camera has come.
        if self.faith.watch.is_none_or(|(place, end)| place != at || now > end) {
            self.faith.looked = now;
        }
        self.faith.watch = Some((at, now + 12));
        if now < self.faith.looked + 6 || !self.regicide.shows(at) {
            return true;
        }
        let (mut guards, mut relief) = (0.0, 0.0);
        let low = self.faith.crest.saturating_sub(90_000);
        for other in (low..=self.faith.crest.saturating_add(400)).map(EntityId) {
            let Some(u) = v.w.unit(other) else { continue };
            if u.mine || !u.alive() || !u.is_military() || !near(u.tile(), at, 48) {
                continue;
            }
            let worth = self.of(u.kind()).worth * (0.3 + 0.7 * f64::from(u.health()));
            if near(u.tile(), at, 17) {
                // Men of a third realm may be his friends as well: they would keep the town for him.
                guards += worth * if u.owner() == seat.owner { 1.0 } else { 0.8 };
            } else if u.owner() == seat.owner {
                relief += worth;
            }
        }
        // A Castle may have been begun since we last saw the place.
        let castle = (0..=self.faith.crest.saturating_add(400)).rev().take(90_000).any(|i| {
            v.w.building(EntityId(i)).is_some_and(|b| {
                b.kind() == B::Castle && b.owner() == seat.owner && near(b.center(), at, 16)
            })
        });
        if castle || guards > ours * 0.25 || guards + relief * 0.6 > ours * 0.45 {
            eprintln!("{now}s {:?} is well kept: {guards:.0}+{relief:.0} against {ours:.0}, castle {castle}", seat.owner);
            self.faith.spared.insert(id, now + 420);
            let Some(next) = self.false_friend(v, Some(at)) else { return false };
            let to = self.faith.seats.get(&next).map_or(at, Seat::at);
            self.faith.goal = Some(next);
            self.faith.until = now + 80 + gap(at, to) as u64 * 2;
            return true;
        }
        eprintln!("{now}s the pact with {:?} ends: {guards:.0}+{relief:.0} against {ours:.0}", seat.owner);
        self.pact.break_with(seat.owner);
        let war = Order::Diplomacy { player: seat.owner, stance: Stance::Enemy };
        self.send(o, war, "turn on", NONE, 0);
        // As many as find room strike at the walls, the others at whoever comes to defend them.
        let mut ranks: Vec<(i64, EntityId)> =
            men.iter().map(|u| (distance_squared(u.tile(), at), u.id())).collect();
        ranks.sort_unstable();
        let units: Vec<EntityId> = ranks.into_iter().take(WALL).map(|r| r.1).collect();
        self.send(o, Order::AttackSelection { units, target: id }, "first blow", NONE, 0);
        self.faith.watch = Some((at, now + 50));
        self.faith.seats.retain(|_, s| s.owner != seat.owner);
        self.known.insert(
            id,
            Known { owner: seat.owner, kind: seat.kind, area: seat.area, royal: seat.first, weak: false },
        );
        self.faith.rest = now + 45;
        let all: Vec<&Unit> = men.iter().collect();
        self.storm(v, &all, seat.owner, id);
        false
    }

    /// Whether another realm may follow a fallen one without a fair fight.
    pub(super) fn easy(&self, p: PlayerId, force: f64) -> bool {
        let forts = self.known.values().filter(|k| k.owner == p && k.kind == B::Castle && fort(k.kind)).count();
        self.war.seen_of(p) * 1.5 + 6.0 + forts as f64 * 8.0 < force
    }
}
