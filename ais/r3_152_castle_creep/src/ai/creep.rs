//! The creep: masons walk behind the host, and wherever it meets a fort they raise ours just
//! outside his arrows. A Castle shoots eight tiles from its walls, a Town Center six, so a Castle
//! eleven tiles from the middle of a Town Center hits the town and is not hit.
use super::{Ai, KIND, NONE, Out, SITE, View, fort, gap, key, near, toward};
use aoe_sdk::{
    BuildingKind as B, EntityId, Order, TileCoord, Unit, UnitKind as U, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const MASONS: usize = 7;

#[derive(Default)]
pub struct Creep {
    pub crew: BTreeSet<EntityId>,
    /// When each forward work was first seen, so that nobody guards one for ever.
    works: BTreeMap<EntityId, u64>,
    raised: [u32; 3],
}

/// The host the masons follow.
#[derive(Clone, Copy)]
pub struct Lead {
    pub at: TileCoord,
    pub men: usize,
    /// His building the host goes for.
    pub aim: Option<TileCoord>,
    pub fighting: bool,
}

impl Creep {
    pub fn describe(&self) -> String {
        format!(
            "masons {} castles {} towers {} schools {}",
            self.crew.len(),
            self.raised[0],
            self.raised[1],
            self.raised[2]
        )
    }
}

impl Ai {
    /// Our own unfinished Castle or Tower before this enemy place: the host stands guard over it.
    pub fn rising(&self, v: &View<'_>, foe: TileCoord) -> Option<TileCoord> {
        v.b.iter()
            .filter(|b| !b.complete() && fort(b.kind()) && b.kind() != B::TownCenter)
            .filter(|b| near(b.center(), foe, 24))
            .find(|b| {
                let patience = if b.kind() == B::Castle { 240 } else { 110 };
                self.creep.works.get(&b.id()).is_none_or(|t| v.now < t + patience)
            })
            .map(|b| b.center())
    }

    /// What our own finished forts add to a fight at this place.
    pub fn cover(&self, v: &View<'_>, at: TileCoord) -> f64 {
        v.b.iter()
            .filter(|b| b.complete() && fort(b.kind()) && near(b.center(), at, 12))
            .map(|b| match b.kind() {
                B::Castle => 12.0 + b.garrison().len() as f64 * 0.8,
                B::TownCenter => 1.0 + b.garrison().len() as f64 * 0.6,
                _ => 2.0,
            })
            .sum()
    }

    /// The foremost Castle of ours, if it stands away from home.
    pub fn bastion(&self, v: &View<'_>) -> Option<TileCoord> {
        let front = self.war.spearhead().or(self.war.front())?;
        v.b.iter()
            .filter(|b| b.kind() == B::Castle && b.complete() && !near(b.center(), v.home, 24))
            .map(|b| b.center())
            .min_by_key(|c| (distance_squared(*c, front), *c))
    }

    pub fn run_creep(&mut self, v: &View<'_>, o: &mut Out<'_>, alarm: bool) {
        let alive: BTreeSet<EntityId> = v.v.iter().map(Unit::id).collect();
        self.creep.crew.retain(|id| alive.contains(id));
        let mut seen = BTreeMap::new();
        for b in v.b.iter().filter(|b| !b.complete() && fort(b.kind())) {
            seen.insert(b.id(), self.creep.works.get(&b.id()).copied().unwrap_or(v.now));
        }
        self.creep.works = seen;
        self.strongholds(v, o, alarm);
        let lead = self.war.lead().filter(|_| v.castle() && v.count >= 38);
        let Some(lead) = lead else {
            self.dismiss(v, o);
            return;
        };
        let stone = o.bank.stone;
        let price = v.building_cost(B::Castle).stone;
        let close = lead.aim.is_some_and(|a| near(a, lead.at, 42));
        let bastion = v
            .b
            .iter()
            .filter(|b| b.kind() == B::Castle && b.complete() && !near(b.center(), v.home, 24))
            .map(|b| b.center())
            .filter(|c| near(*c, lead.at, 34))
            .min_by_key(|c| (distance_squared(*c, lead.at), *c));
        let wanted = if stone + 150 >= price || close && stone >= 125 || bastion.is_some() {
            if v.count >= 60 { MASONS } else { 5 }
        } else {
            0
        };
        if wanted == 0 && !v.b.iter().any(|b| self.creep.works.contains_key(&b.id())) {
            self.dismiss(v, o);
            return;
        }
        if self.creep.crew.len() < wanted && self.due("masons", v.now, 10) {
            let mut hands: Vec<(i64, EntityId)> = v
                .v
                .iter()
                .filter(|u| {
                    !o.busy.contains(&u.id())
                        && !self.creep.crew.contains(&u.id())
                        && !matches!(u.state.task, UnitTask::Building | UnitTask::Seeding)
                        && v.walk(u.tile(), lead.at)
                })
                .map(|u| {
                    let extra = if u.state.task == UnitTask::Farming { 900 } else { 0 };
                    (distance_squared(u.tile(), lead.at) + extra, u.id())
                })
                .collect();
            hands.sort_unstable();
            let missing = wanted - self.creep.crew.len();
            self.creep.crew.extend(hands.into_iter().take(missing).map(|h| h.1));
        }
        o.busy.extend(self.creep.crew.iter().copied());

        // --- Works begun: every mason who stands about goes there.
        let crew: Vec<&Unit> =
            v.v.iter().filter(|u| self.creep.crew.contains(&u.id())).collect();
        if crew.is_empty() {
            return;
        }
        let open = v
            .b
            .iter()
            .filter(|b| !b.complete() && near(b.center(), lead.at, 40))
            .filter(|b| {
                fort(b.kind()) || matches!(b.kind(), B::Barracks | B::SiegeWorkshop)
            })
            .min_by_key(|b| (b.kind() != B::Castle, distance_squared(b.center(), lead.at), b.id()));
        if let Some(b) = open {
            let builders: Vec<EntityId> = crew
                .iter()
                .filter(|u| u.state.task != UnitTask::Building)
                .map(|u| u.id())
                .collect();
            if !builders.is_empty() && self.due("lay stones", v.now, 6) {
                let order = Order::Construct { builders, building: b.id() };
                self.send(o, order, "mason", NONE, 0);
            }
            return;
        }
        // --- The next step towards him.
        if let Some(aim) = lead.aim.filter(|_| close)
            && self.next_step(v, o, lead, aim, stone >= price)
        {
            return;
        }
        // --- Schools beside the foremost Castle.
        if let Some(base) = bastion
            && !lead.fighting
        {
            let beside = |k: B| {
                v.b.iter().filter(|b| b.kind() == k && near(b.center(), base, 16)).count()
            };
            let schools = if v.count >= 110 { 4 } else { 2 };
            let kind = if beside(B::Barracks) < 1 {
                Some(B::Barracks)
            } else if beside(B::SiegeWorkshop) < 1 && v.total(B::SiegeWorkshop) < 4 {
                Some(B::SiegeWorkshop)
            } else if beside(B::Barracks) < schools {
                Some(B::Barracks)
            } else {
                None
            };
            if let Some(kind) = kind {
                if o.has(v.building_cost(kind)) {
                    if self.raise(v, o, kind, toward(base, v.home, 6), 8) {
                        self.creep.raised[2] += 1;
                        return;
                    }
                } else {
                    o.save(v.building_cost(kind));
                }
            }
        }
        // --- Otherwise they keep behind the shields.
        let rear = bastion
            .filter(|c| near(*c, lead.at, 16))
            .map_or(toward(lead.at, v.home, 9), |c| toward(c, v.home, 4));
        let strays: Vec<EntityId> =
            crew.iter().filter(|u| !near(u.tile(), rear, 7)).map(|u| u.id()).collect();
        if !strays.is_empty() && self.due("follow", v.now, 10) {
            let to = self.standable(v, rear);
            for unit in strays {
                self.send(o, Order::Move { unit, to }, "follow", NONE, 0);
            }
        }
    }

    /// Nobody to follow: the masons walk home and work again.
    fn dismiss(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        for id in std::mem::take(&mut self.creep.crew) {
            let far = v.w.unit(id).is_some_and(|u| {
                u.state.task != UnitTask::Building
                    && !v.towns.iter().any(|t| near(u.tile(), *t, 24))
            });
            if far {
                let to = self.standable(v, toward(v.hold(v.home), v.home, 3));
                self.send(o, Order::Move { unit: id, to }, "masons home", NONE, 0);
            }
        }
    }

    /// A Castle, or a Tower while there is no stone for one, right before his next fort.
    fn next_step(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        lead: Lead,
        aim: TileCoord,
        rich: bool,
    ) -> bool {
        if lead.men < 12 || self.banned(KIND, B::Castle as u64) {
            return false;
        }
        // The fort that guards the aim, or the aim itself.
        let mark = self
            .known
            .values()
            .filter(|k| fort(k.kind) && near(k.at(), aim, 16))
            .min_by_key(|k| (distance_squared(k.at(), lead.at), k.at()))
            .map_or((aim, 10), |k| {
                (
                    k.at(),
                    match k.kind {
                        B::TownCenter => 11,
                        B::Castle => 14,
                        _ => 12,
                    },
                )
            });
        let (foe, step) = mark;
        let own = |reach: i32, only: bool| {
            v.b.iter().any(|b| {
                fort(b.kind())
                    && b.kind() != B::TownCenter
                    && (!only || b.kind() == B::Castle)
                    && near(b.center(), foe, reach)
            })
        };
        if own(19, true) {
            return false;
        }
        let kind = if rich {
            B::Castle
        } else if o.bank.stone >= 125
            && o.bank.stone < 420
            && lead.men >= 16
            && !own(22, false)
            && v.can(B::WatchTower)
        {
            B::WatchTower
        } else {
            return false;
        };
        if !v.can(kind) || !o.has(v.building_cost(kind)) {
            return false;
        }
        for back in [0, 3, 6, 9] {
            let at = toward(foe, lead.at, step + back);
            // No other roof of his may reach the masons.
            if self.covered(at, step.min(12) - 1) || gap(at, lead.at) > 40.0 {
                continue;
            }
            if self.raise(v, o, kind, at, 3) {
                self.creep.raised[usize::from(kind != B::Castle)] += 1;
                eprintln!("{}s {kind:?} at {at:?} before {foe:?}, {} men", v.now, lead.men);
                return true;
            }
        }
        // Nothing fits here: look again in a while.
        self.ban(KIND, B::Castle as u64, v.now + 12);
        false
    }

    /// The masons found a building near a tile.
    fn raise(&mut self, v: &View<'_>, o: &mut Out<'_>, kind: B, at: TileCoord, reach: i32) -> bool {
        let builders: Vec<EntityId> = self.creep.crew.iter().copied().collect();
        if builders.is_empty() || self.banned(KIND, 500 + kind as u64) {
            return false;
        }
        // First with a lane around it, then wherever it fits; fords are passed over.
        let mut avoid = self.refused_sites();
        let mut origin = None;
        for (reach, space) in [(reach, 1), (reach + 2, 0)] {
            for _ in 0..6 {
                let Some(site) = v.w.find_build_site(kind, at, reach, space, &avoid) else { break };
                if !self.wet(v, kind, site) {
                    origin = Some(site);
                    break;
                }
                avoid.push(site);
            }
            if origin.is_some() {
                break;
            }
        }
        let Some(origin) = origin else { return false };
        if !o.pay(v.building_cost(kind)) {
            return false;
        }
        self.ban(KIND, 500 + kind as u64, v.now + 4);
        self.send(o, Order::Build { builders, kind, origin }, "forward", SITE, key(origin));
        true
    }

    /// The strongholds at home: a Tower at the gate in the Feudal Age, the first Castle on the side
    /// of the enemy, and when the stone is plenty one for every town.
    fn strongholds(&mut self, v: &View<'_>, o: &mut Out<'_>, alarm: bool) {
        if v.age < aoe_sdk::Age::Feudal {
            return;
        }
        let stone = o.bank.stone;
        let castles = v.total(B::Castle);
        if v.castle() && v.can(B::Castle) {
            let price = v.building_cost(B::Castle).stone;
            let open = castles > v.done(B::Castle);
            let abroad = self.war.lead().is_some();
            // Stone for the masons of a marching host comes first.
            let plenty = stone >= price * 2 || (!abroad && stone >= price + 350);
            if castles == 0 && stone >= price {
                // A crowded town has no room for four tiles by four: the next town is asked then.
                let turn = (v.now / 12) as usize % v.towns.len().max(1);
                let town = v.towns.get(turn).copied().unwrap_or(v.home);
                let at = toward(town, self.gate_of(v, town), 9);
                self.build(v, o, B::Castle, at, 8, 7);
            } else if !open && plenty {
                let bare: Vec<TileCoord> = v
                    .towns
                    .iter()
                    .copied()
                    .filter(|t| {
                        !v.b.iter().any(|b| b.kind() == B::Castle && near(b.center(), *t, 24))
                    })
                    .collect();
                if !bare.is_empty() {
                    let bare = bare[(v.now / 12) as usize % bare.len()];
                    let at = toward(bare, self.gate_of(v, bare), 8);
                    self.build(v, o, B::Castle, at, 8, 7);
                }
            }
            return;
        }
        // The stone everybody starts with buys one Tower, where the first raid will come.
        let settled = v.total(B::Blacksmith) > 0 && v.total(B::Market) > 0;
        if v.towers() == 0
            && (settled || alarm || self.losses.len() >= 2)
            && v.count >= 20
            && o.has(v.building_cost(B::WatchTower))
        {
            let at = match self.losses.back() {
                Some((_, at)) if near(*at, v.home, 22) => *at,
                _ => toward(v.home, self.gate_of(v, v.home), 9),
            };
            self.build(v, o, B::WatchTower, at, 6, 4);
        }
    }

    /// The nearest enemy place a town looks at.
    pub fn gate_of(&self, v: &View<'_>, town: TileCoord) -> TileCoord {
        self.known
            .values()
            .map(super::Known::at)
            .min_by_key(|k| (distance_squared(*k, town), *k))
            .unwrap_or_else(|| {
                let (w, h) = v.w.map_size();
                TileCoord::new(w / 2, h / 2)
            })
    }

    /// Trebuchets, from the Castle nearest to the war: they outrange every fort.
    pub fn trebuchets(&mut self, v: &View<'_>, o: &mut Out<'_>, wanted: usize) {
        if v.age < aoe_sdk::Age::Imperial || v.done(B::Castle) == 0 {
            return;
        }
        let engines = v
            .men
            .iter()
            .filter(|u| matches!(u.kind(), U::Trebuchet | U::TrebuchetUnpacked))
            .count()
            + v.b.iter().flat_map(|b| b.state.queued_units()).filter(|k| *k == U::Trebuchet).count();
        if engines >= wanted || !v.options(B::Castle).contains(&U::Trebuchet) {
            return;
        }
        let front = self.war.spearhead().or(self.war.front()).unwrap_or(v.home);
        let shop = v
            .b
            .iter()
            .filter(|b| b.kind() == B::Castle && b.idle())
            .min_by_key(|b| (distance_squared(b.center(), front), b.id()));
        let Some(shop) = shop else { return };
        let price = v.unit_cost(U::Trebuchet);
        if o.pay(price) {
            let order = Order::Train { building: shop.id(), kind: U::Trebuchet };
            self.send(o, order, "trebuchet", NONE, 0);
        } else if engines < 2 {
            o.save(price);
        }
    }
}
