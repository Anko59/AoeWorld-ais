//! The Field Marshal's host. One General is raised at the Castle closest to home; every school
//! within reach of him recruits into his squads (the engine routes the recruits to him). The
//! soldiers he commands are kept out of the field hosts of war.rs, so they hold the town.
//! Ported from the second AI (staff.rs) to the census-free Turn of this one.
use super::{Ai, Ask, Turn, near, toward};
use aoe_sdk::{
    Age, BuildingKind as B, Economy, EntityId, Order, RallyTarget, SquadKind, Tech,
    TileCoord, UnitKind as U, WorldPosition, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Staff {
    pub delegated: BTreeSet<EntityId>,
    rallied: BTreeMap<EntityId, TileCoord>,
    pub depot: Option<TileCoord>,
    pub expecting: bool,
    pub retry: u64,
    raised: u32,
    started: Option<u64>,
    review: u64,
}

impl Ai {
    /// Commission a General at the Castle nearest home. Returns true while the price is saved.
    pub(super) fn commission(&mut self, turn: &mut Turn<'_>, eco: &Economy,
                            hands: usize, n: usize, crisis: bool) -> bool {
        self.staff.delegated.clear();
        self.staff.expecting = false;
        let home = self.home.unwrap_or(TileCoord::new(0, 0));
        let sites = turn.world.my_buildings(None);
        let Some(castle) = sites.iter().filter(|b| b.kind() == B::Castle)
            .min_by_key(|b| (!b.complete(), distance_squared(home, b.center()), b.id())) else {
            self.staff.depot = None;
            self.staff.started = None;
            return false;
        };
        let depot = castle.center();
        self.staff.depot = Some(depot);
        if self.due("muster", turn.now, 6 * turn.hz) {
            let at = self.standable(turn.world, toward(depot, home, 6));
            if let Ok(p) = WorldPosition::from_tile_center(at) {
                let mut left = 5;
                for b in sites.iter().filter(|b| matches!(b.kind(),
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop) &&
                    b.complete() && near(b.center(), depot, 37)) {
                    if self.staff.rallied.get(&b.id()) == Some(&depot) {
                        continue;
                    }
                    self.staff.rallied.insert(b.id(), depot);
                    self.send(turn, Order::SetRally { building: b.id(), target: RallyTarget::Ground(p) },
                              Ask::Other("muster"));
                    left -= 1;
                    if left == 0 {
                        break;
                    }
                }
            }
        }
        let queued = sites.iter().any(|b| b.state.queued_units().any(|k| k == U::General));
        let officers = turn.world.my_units(Some(U::General)).len();
        let first = self.staff.raised == 0;
        self.staff.expecting = queued;
        let s = eco.stockpile();
        let windfall = s.food > 1300 && s.gold > 1150;
        // A new army needs enough nearby schools, and its own payroll.
        let ready = if officers == 0 {
            hands >= 40 && (n >= 9 || windfall)
        } else {
            (eco.age() == Age::Imperial || windfall) && n >= officers * 100
                && hands >= 90 && officers < 10
        };
        if !ready || queued || turn.now < self.staff.retry || crisis && !windfall {
            self.staff.started = None;
            return false;
        }
        let price = turn.unit_cost(U::General);
        let flow = eco.state.recent_deliveries;
        let soon = u64::from(s.gold) + flow[2] * if first { 4 } else { 2 } >= u64::from(price.gold)
            && u64::from(s.food) + flow[0] * 2 >= u64::from(price.food);
        if !soon && !turn.has(price) && self.staff.started.is_none() {
            return false;
        }
        let start = *self.staff.started.get_or_insert(turn.now);
        if turn.now > start + 185 * turn.hz {
            self.staff.retry = turn.now + 90 * turn.hz;
            self.staff.started = None;
            return false;
        }
        self.staff.expecting = true;
        self.purse = price.gold;
        if castle.complete() && castle.state.production_queue.is_empty() && turn.pay(price) {
            let building = castle.id();
            self.send(turn, Order::Train { building, kind: U::General }, Ask::Other("commission"));
            self.staff.started = None;
            self.staff.raised += 1;
            self.staff.retry = turn.now + 70 * turn.hz;
            eprintln!("{}s commissioning General {} for {} troops", turn.world.seconds(), self.staff.raised, n);
        } else {
            turn.bank.gold = turn.bank.gold.saturating_sub(price.gold);
            if s.gold >= price.gold * 2 / 3 || flow[2] >= u64::from(price.gold / 2) {
                turn.bank.food = turn.bank.food.saturating_sub(price.food);
            }
        }
        true
    }

    /// The sliders choose between roles at each school the General may use. Schools that
    /// he uses are marked delegated, and the town's own training skips them.
    pub(super) fn recruit(&mut self, turn: &mut Turn<'_>, eco: &Economy,
                         saving: bool, crisis: bool, workers: usize, soldiers: usize) {
        let s = eco.stockpile();
        let (riders, bows, _) = self.foes_seen();
        let light = eco.has_researched(Tech::LightCavalry);
        let mut tutors = Vec::new();
        let review = turn.now >= self.staff.review;
        if review {
            self.staff.review = turn.now + 16 * turn.hz;
        }
        let generals = turn.world.my_units(Some(U::General));
        for g in generals.iter().filter(|g| g.alive()) {
            let Some(a) = g.general() else { continue };
            let [inf, arch, heavy, engines, scout] = a.counts.map(usize::from);
            let n = usize::from(a.army_size);
            let room = |arm: SquadKind| {
                a.squads.iter().any(|sq| sq.is_none_or(|q| q.kind == arm && q.size < arm.capacity()))
            };
            let garrison = self.staff.depot.is_some_and(|t| near(g.tile(), t, 45));
            // Do not open a second siege squad when one full squad will do.
            let mut mix = [0; 5];
            let rich = s.gold > 600 && turn.bank.food > 320;
            let food = crisis || soldiers * 3 < workers || turn.bank.food > 75 || workers >= 85;
            if room(SquadKind::Infantry) && food {
                mix[0] = 85;
            }
            if room(SquadKind::Archers) && arch < (n / 6 + 2).min(15)
                && (s.wood > 95 || arch < 3 && n >= 14 || crisis) {
                mix[1] = 14;
            }
            if room(SquadKind::Cavalry) && heavy + scout < (n / 7 + 2).min(10)
                && food && (rich || bows >= 6 && s.gold > 160 || s.food > 550
                    || heavy + scout < 2 && n >= 22 && riders < 12 && s.gold >= 135) {
                if rich || s.gold >= 135 {
                    mix[2] = 12;
                }
                if light {
                    mix[4] = if rich { 3 } else { 11 };
                }
            }
            if room(SquadKind::Siege) && n >= 28 && engines < (n / 25 + 1).min(5)
                && !self.war.ramless && s.wood >= 155 && !crisis {
                mix[3] = 4;
            }
            // Avoid needlessly tying up queues if the General has no budget.
            if !review && a.training && !saving {
                mix = a.mix;
            }
            let enable = !saving && mix != [0; 5] && (review || a.training || crisis || a.mix == [35, 30, 20, 10, 5])
                && (garrison || n > 0) && (inf < 165 || mix[1..].iter().any(|w| *w > 0));
            if enable && a.mix != mix {
                self.send(turn, Order::GeneralMix { unit: g.id(), mix }, Ask::Other("mix"));
            }
            if a.training != enable {
                self.send(turn, Order::GeneralTrain { unit: g.id(), enabled: enable }, Ask::Other("recruit"));
            }
            if enable {
                tutors.push((g.tile(), mix));
            }
        }
        let buildings = turn.world.my_buildings(None);
        for b in &buildings {
            let slot = match b.kind() {
                B::Barracks => 0,
                B::Stable => 2,
                B::ArcheryRange => 1,
                B::SiegeWorkshop => 3,
                _ => continue,
            };
            if tutors.iter().any(|(at, m)| near(*at, b.footprint().min, 49)
                && (m[slot] > 0 || slot == 2 && m[4] > 0)) {
                self.staff.delegated.insert(b.id());
            }
        }
    }
}
