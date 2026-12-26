//! Schools at the front. A crew of Villagers follows the biggest host and raises two Barracks and a
//! Range a short walk behind it, on the better ground if there is any. (After Infantry Tide, r3_066,
//! and Storm and Tide, r3_087.)
use super::{Ai, Ask, Turn, gap, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Order, TileCoord, Unit, UnitTask, distance_squared,
};
use std::collections::BTreeSet;

const SCHOOLS: [B; 3] = [B::Barracks, B::ArcheryRange, B::Barracks];

pub struct Camp {
    pub at: TileCoord,
    pub crew: BTreeSet<EntityId>,
    pub until: u64,
}

fn school(b: &Building) -> bool {
    matches!(b.kind(), B::Barracks | B::ArcheryRange)
}

impl Ai {
    pub fn vanguard(
        &mut self,
        turn: &mut Turn<'_>,
        soldiers: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let world = turn.world;
        if let Some(mut camp) = self.camp.take() {
            let crew: Vec<Unit> =
                villagers.iter().filter(|v| camp.crew.contains(&v.id())).copied().collect();
            camp.crew = crew.iter().map(Unit::id).collect();
            let local: Vec<&Building> =
                buildings.iter().filter(|b| school(b) && near(b.center(), camp.at, 24)).collect();
            let done = local.iter().filter(|b| b.complete()).count();
            if done >= SCHOOLS.len() || crew.len() < 2 || turn.now > camp.until {
                eprintln!(
                    "{}s front camp at {:?}: {done} schools, crew {}",
                    world.seconds(),
                    camp.at,
                    crew.len()
                );
                return;
            }
            busy.extend(camp.crew.iter().copied());
            let here: Vec<Unit> =
                crew.iter().filter(|v| near(v.tile(), camp.at, 16)).copied().collect();
            if here.len() * 2 >= crew.len() {
                if let Some(open) = local.iter().find(|b| !b.complete()) {
                    let idle: Vec<EntityId> = here
                        .iter()
                        .filter(|v| v.state.task != UnitTask::Building)
                        .map(Unit::id)
                        .collect();
                    if !idle.is_empty() && self.due("camp hands", turn.now, 5 * turn.hz) {
                        let order = Order::Construct { builders: idle, building: open.id() };
                        self.send(turn, order, Ask::Other("camp hands"));
                    }
                } else if let Some(kind) = SCHOOLS.get(local.len()) {
                    let mut hired = BTreeSet::new();
                    self.build(turn, *kind, camp.at, 12, 5, &here, &mut hired);
                }
            }
            let to = self.standable(world, camp.at);
            for v in &crew {
                if v.idle()
                    && !near(v.tile(), camp.at, 13)
                    && self.due_unit(v.id(), turn.now, 8 * turn.hz)
                {
                    self.send(turn, Order::Move { unit: v.id(), to }, Ask::Goal(to));
                }
            }
            self.camp = Some(camp);
            return;
        }

        if soldiers < 40
            || turn.bank.wood < 400
            || villagers.len() < 60
            || !self.due("camp", turn.now, 30 * turn.hz)
        {
            return;
        }
        let Some(front) = self.war.spearhead(30) else { return };
        // The nearest school of ours says how far the next man has to walk.
        let Some(base) = buildings
            .iter()
            .filter(|b| school(b) && b.complete())
            .map(Building::center)
            .min_by_key(|b| distance_squared(*b, front))
        else {
            return;
        };
        if gap(base, front) < 48.0 {
            return;
        }
        let at = self.standable(world, toward(front, base, 14));
        let at = self.perch(turn, at, front, 8).unwrap_or(at);
        let shot = self
            .known
            .values()
            .any(|k| super::volley::arrows(k.kind) > 0 && near(k.center(), at, 18));
        if shot || self.barren.iter().any(|(b, _)| near(*b, at, 14)) {
            return;
        }
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                    && (!world.land_known(v.tile()) || world.land_reachable(v.tile(), at))
            })
            .collect();
        hands.sort_by_key(|v| {
            let farmer = if v.state.task == UnitTask::Farming { 30 } else { 0 };
            (gap(v.tile(), at) as i64 + farmer, v.id())
        });
        if hands.len() < 5 {
            return;
        }
        let far = gap(hands[0].tile(), at);
        let crew: BTreeSet<EntityId> = hands.iter().take(5).map(|v| v.id()).collect();
        busy.extend(crew.iter().copied());
        eprintln!("{}s front camp for {at:?}, {far:.0} tiles away", world.seconds());
        for id in &crew {
            self.send(turn, Order::Move { unit: *id, to: at }, Ask::Goal(at));
        }
        self.barren.push((at, turn.now + 600 * turn.hz));
        self.camp = Some(Camp { at, crew, until: turn.now + (200 + far as u64 * 2) * turn.hz });
    }
}
