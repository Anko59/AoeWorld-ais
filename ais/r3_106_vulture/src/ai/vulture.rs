//! Confirmed-carcase hunting and land taken from destroyed Town Centers.
use super::{fighter, siege};
use aoe_sdk::{Age, BuildingKind as B, EntityId, Event, Formation, Order, PlayerId,
    TileCoord, Unit, UnitKind as U, World, distance_squared as d2, program::Orders, rules};
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy)]
struct Loss { owner: PlayerId, at: TileCoord, at_tick: u64, soldier: bool }
#[derive(Clone, Copy)]
struct Chance { owner: PlayerId, at: TileCoord, until: u64, counter: bool }

#[derive(Default)]
pub struct Vulture {
    losses: VecDeque<Loss>,
    chance: Option<Chance>,
    towns: BTreeMap<EntityId, (PlayerId, TileCoord)>,
    ruins: Vec<(TileCoord, u64)>,
    last_attack: u64,
    last_colony: u64,
}

fn near(a: TileCoord, b: TileCoord, r: i32) -> bool { d2(a, b) <= i64::from(r * r) }
fn trainer(k: B) -> bool {
    matches!(k, B::TownCenter | B::Barracks | B::ArcheryRange | B::Stable |
        B::SiegeWorkshop | B::Castle | B::Dock | B::Monastery)
}

impl Vulture {
    pub fn command(&mut self, w: &World, events: &[Event], o: &mut Orders,
        home: TileCoord, fighters: &[Unit], rams: &[Unit], now: u64)
    {
        for b in w.known_enemy_buildings() {
            if b.kind() == B::TownCenter { self.towns.insert(b.id(), (b.owner(), b.center())); }
        }
        for event in events {
            match *event {
                Event::UnitDied { owner, mine: false, tile, kind, .. } => {
                    self.losses.push_back(Loss { owner, at: tile, at_tick: now,
                        soldier: kind != U::Villager && kind != U::Scout });
                }
                Event::BuildingDestroyed { id, mine: false, kind: B::TownCenter, .. } => {
                    if let Some((_, at)) = self.towns.remove(&id) {
                        self.ruins.push((at, now));
                    }
                }
                _ => {}
            }
        }
        while self.losses.front().is_some_and(|l| now > l.at_tick + 20) {
            self.losses.pop_front();
        }
        self.ruins.retain(|(_, at)| now < *at + 240);
        let mut wounds: BTreeMap<PlayerId, (usize, usize, TileCoord, u64)> = BTreeMap::new();
        for loss in self.losses.iter().filter(|l| now <= l.at_tick + 14) {
            let wound = wounds.entry(loss.owner).or_insert((0, 0, loss.at, loss.at_tick));
            if loss.soldier { wound.0 += 1; } else { wound.1 += 1; }
            wound.2 = loss.at;
            wound.3 = wound.3.max(loss.at_tick);
        }
        let mut best: Option<(usize, Chance)> = None;
        for (owner, (soldiers, workers, at, tick)) in wounds {
            if soldiers < 4 && workers < 5 { continue; }
            let counter = near(home, at, 42);
            let score = soldiers * 2 + workers + if counter { 10 } else { 0 };
            let chance = Chance { owner, at, until: tick + 45, counter };
            if best.is_none_or(|(old, _)| score > old) { best = Some((score, chance)); }
        }
        if let Some((_, chance)) = best {
            match &mut self.chance {
                Some(old) if old.owner == chance.owner => {
                    old.until = old.until.max(chance.until);
                    old.at = chance.at;
                    old.counter |= chance.counter;
                }
                _ => self.chance = Some(chance),
            }
        }
        if self.chance.is_some_and(|c| c.until < now) { self.chance = None; }
        self.hunt(w, o, home, fighters, rams, now);
        self.colony(w, o, fighters.len() + rams.len(), now);
    }

    fn hunt(&mut self, w: &World, o: &mut Orders, home: TileCoord,
        fighters: &[Unit], rams: &[Unit], now: u64)
    {
        let Some(chance) = self.chance else { return };
        if now < self.last_attack + 2 { return; }
        let mut army: Vec<Unit> = fighters.iter().chain(rams.iter()).copied()
            .filter(|u| u.commanded_by().is_none()).collect();
        if army.len() < if chance.counter { 7 } else { 12 } { return; }
        army.sort_by_key(|u| (d2(u.tile(), home), u.id()));
        let guard = if chance.counter { 0 } else { (army.len() / 4).clamp(2, 35) };
        let field: Vec<EntityId> = army.iter().skip(guard).map(Unit::id).collect();
        if field.is_empty() { return; }
        let enemies = w.visible_enemies();
        let worker = enemies.iter().filter(|u| u.owner() == chance.owner && u.kind() == U::Villager)
            .min_by_key(|u| (d2(u.tile(), chance.at), u.id()));
        let building = w.known_enemy_buildings().into_iter()
            .filter(|b| b.owner() == chance.owner && trainer(b.kind()))
            .min_by_key(|b| (d2(b.center(), chance.at), b.id()));
        let target = if chance.counter {
            worker.map(|u| (u.id(), u.tile())).or_else(|| building.map(|b| (b.id(), b.center())))
        } else {
            building.map(|b| (b.id(), b.center())).or_else(|| worker.map(|u| (u.id(), u.tile())))
        };
        if let Some((id, at)) = target {
            for part in field.chunks(40) {
                o.send(Order::AttackSelection { units: part.to_vec(), target: id });
            }
            o.focus_view(Some(at));
        } else {
            for part in field.chunks(45) {
                o.send(Order::FormationMove { units: part.to_vec(), formation: Formation::Box,
                    to: chance.at, queued: false, attack_move: true });
            }
            o.focus_view(Some(chance.at));
        }
        self.last_attack = now;
    }

    fn colony(&mut self, w: &World, o: &mut Orders, soldiers: usize, now: u64) {
        if now < self.last_colony + 10 || soldiers < 22 { return; }
        let Some(eco) = w.economy() else { return };
        if !matches!(eco.age(), Age::Castle | Age::Imperial) { return; }
        let towns = w.my_buildings(Some(B::TownCenter));
        if towns.len() >= 6 || towns.iter().any(|t| !t.complete()) { return; }
        let Some((at, _)) = self.ruins.iter().copied()
            .filter(|(at, _)| towns.iter().all(|t| !near(t.center(), *at, 22)))
            .min_by_key(|(at, _)| towns.iter().map(|t| d2(t.center(), *at)).min().unwrap_or(0))
        else { return };
        let researched: Vec<_> = eco.researched().collect();
        let price = w.civilisation().map_or_else(|| rules::building_cost(B::TownCenter),
            |c| c.building_cost(B::TownCenter, &researched));
        if !eco.can_afford(price) { return; }
        let mut crew = w.my_units(Some(U::Villager));
        crew.sort_by_key(|v| (d2(v.tile(), at), v.id()));
        let builders: Vec<EntityId> = crew.iter().take(7).map(Unit::id).collect();
        if builders.len() < 4 { return; }
        if let Some(site) = [10, 20, 30].into_iter()
            .find_map(|r| w.find_build_site(B::TownCenter, at, r, 1, &[]))
        {
            o.send(Order::Build { builders, kind: B::TownCenter, origin: site });
            self.last_colony = now;
            self.ruins.retain(|(ruin, _)| !near(*ruin, at, 12));
        }
    }
}
