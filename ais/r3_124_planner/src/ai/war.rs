//! The war: the town is defended first; the host marches when it is as large as the plan and the
//! scouts ask, takes one realm building by building, rams in front of the forts.
use super::{Ai, Ask, Turn, near, toward};
use aoe_sdk::{
    BuildingKind as B, EntityId, Formation, Order, PlayerId, TileCoord, Unit, UnitKind as U,
    Visibility, distance_squared,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct War {
    pub soldiers: usize,
    pub rams: usize,
    pub spears: usize,
    /// Enemy soldiers seen lately: the largest realm's count, and riders, bows and foot.
    pub seen_strength: u32,
    pub seen_mix: [u32; 3],
    /// How many enemies stand at our buildings.
    pub threat: u32,
    pub enemy_places: Vec<TileCoord>,
    sighted: BTreeMap<EntityId, (PlayerId, u8, u64)>,
    known: BTreeMap<EntityId, (PlayerId, B, TileCoord)>,
    target: Option<EntityId>,
    marching: bool,
    launched: usize,
    sheltered: bool,
    probe: u64,
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

/// A soldier the hosts can use.
fn soldier(u: &Unit) -> bool {
    u.is_military() && u.general().is_none()
}

impl Ai {
    fn line(turn: &Turn<'_>, kind: U) -> Option<U> {
        turn.world.civilisation().and_then(|c| c.unit_profile(kind)).map(|p| p.line)
    }

    fn watch(&mut self, turn: &Turn<'_>) {
        let now = turn.now;
        let hz = turn.hz;
        for e in &turn.foes {
            if !e.is_military() || (e.state.can_auto_scout && turn.second < 900) {
                continue;
            }
            let p = e.kind();
            let class = if matches!(p, U::Knight | U::Cavalier | U::Paladin | U::LightCavalry | U::Hussar | U::Scout | U::CamelRider) {
                0
            } else if matches!(p, U::Archer | U::Crossbowman | U::Arbalester | U::Skirmisher | U::EliteSkirmisher | U::CavalryArcher) {
                1
            } else {
                2
            };
            self.war.sighted.insert(e.id(), (e.owner(), class, now));
        }
        self.war.sighted.retain(|_, (_, _, seen)| *seen + 200 * hz > now);
        let mut by: BTreeMap<u32, u32> = BTreeMap::new();
        let mut mix = [0; 3];
        let mut owners: Vec<PlayerId> = Vec::new();
        for (owner, class, _) in self.war.sighted.values() {
            let i = owners.iter().position(|o| o == owner).unwrap_or_else(|| {
                owners.push(*owner);
                owners.len() - 1
            });
            *by.entry(i as u32).or_insert(0) += 1;
            mix[usize::from(*class)] += 1;
        }
        self.war.seen_strength = by.values().copied().max().unwrap_or(0);
        self.war.seen_mix = mix;
        for b in turn.world.known_enemy_buildings() {
            if matches!(b.kind(), B::PalisadeWall | B::StoneWall | B::Road | B::Farm | B::Bridge) {
                continue;
            }
            self.war.known.insert(b.id(), (b.owner(), b.kind(), b.center()));
        }
        // What we look at and do not see is gone.
        let world = turn.world;
        self.war.known.retain(|id, (_, _, at)| {
            world.visibility(*at) != Visibility::Visible || world.building(*id).is_some()
        });
        self.war.enemy_places = self
            .war
            .known
            .values()
            .filter(|(_, k, _)| fort(*k) || matches!(k, B::Barracks | B::Stable | B::ArcheryRange))
            .map(|(_, _, at)| *at)
            .collect();
    }

    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let Some(home) = self.home else {
            return;
        };
        if self.due("watch", turn.now, 3 * turn.hz) {
            self.watch(turn);
        }
        let army: Vec<Unit> = turn.units.iter().filter(|u| soldier(u)).copied().collect();
        let is_ram = |turn: &Turn<'_>, u: &Unit| Self::line(turn, u.kind()) == Some(U::BatteringRam);
        let rams: Vec<EntityId> = army.iter().filter(|u| is_ram(turn, u)).map(|u| u.id()).collect();
        self.war.soldiers = army.len() - rams.len();
        self.war.rams = rams.len();
        self.war.spears = army
            .iter()
            .filter(|u| Self::line(turn, u.kind()) == Some(U::Spearman))
            .count();
        self.scout(turn, home);

        // Who stands at our buildings?
        let mut spots = Vec::new();
        for e in &turn.foes {
            let raider = e.is_military() && !(e.state.can_auto_scout && turn.second < 900);
            if raider && turn.buildings.iter().any(|b| near(b.center(), e.tile(), 12)) {
                spots.push(e.tile());
            }
        }
        self.war.threat = spots.len() as u32;
        self.town.threatened = spots.clone();
        self.shelter(turn, &spots);

        let fighters: Vec<EntityId> = army
            .iter()
            .filter(|u| !rams.contains(&u.id()))
            .map(|u| u.id())
            .collect();
        // The raid nearest home is met by everybody who is not far away on campaign.
        if let Some(&spot) = spots.iter().min_by_key(|t| distance_squared(**t, home)) {
            let big = spots.len() >= 8;
            let guard: Vec<EntityId> = army
                .iter()
                .filter(|u| !rams.contains(&u.id()))
                .filter(|u| !self.war.marching || big || near(u.tile(), home, 40))
                .filter(|u| u.idle() || u.state.attack_target.is_none())
                .map(|u| u.id())
                .collect();
            if !guard.is_empty() && self.due("defend", turn.now, 6 * turn.hz) {
                self.march(turn, guard, spot);
            }
            if big {
                self.war.marching = false;
                return;
            }
            if !self.war.marching {
                return;
            }
        }

        // Where to gather: before the town, on the side of the enemy.
        let foe_side = self
            .war
            .enemy_places
            .iter()
            .min_by_key(|t| distance_squared(**t, home))
            .copied()
            .unwrap_or_else(|| {
                let (w, h) = turn.world.map_size();
                TileCoord::new(w / 2, h / 2)
            });
        let rally = toward(home, foe_side, 14);

        let n = fighters.len();
        let wanted = if turn.second < 1100 {
            18
        } else {
            (40 + self.war.seen_strength as usize / 2).min(110)
        };
        if !self.war.marching && n >= wanted && (turn.second < 1500 || self.war.rams >= 2 || n >= 90) {
            self.war.marching = true;
            self.war.launched = n;
            self.war.target = None;
        }
        if self.war.marching && n < (self.war.launched / 3).max(8) {
            self.war.marching = false;
        }
        if !self.war.marching {
            let lazy: Vec<EntityId> = army
                .iter()
                .filter(|u| u.idle() && !near(u.tile(), rally, 9))
                .map(|u| u.id())
                .collect();
            if !lazy.is_empty() && self.due("rally", turn.now, 8 * turn.hz) {
                self.march(turn, lazy, rally);
            }
            return;
        }
        self.campaign(turn, home, &army, &rams, fighters);
    }

    /// The building to take next: stay with one realm, Town Centers first once rams are there.
    fn choose(&mut self, turn: &Turn<'_>, from: TileCoord) -> Option<EntityId> {
        let early = turn.second < 1100;
        let rams = self.war.rams >= 2 || self.war.soldiers >= 90;
        let current = self.war.target.and_then(|t| self.war.known.get(&t)).map(|k| k.0);
        self.war
            .known
            .iter()
            .filter(|(id, _)| !self.bad_foes.contains_key(id))
            .min_by_key(|(id, (owner, kind, at))| {
                let mut score = (distance_squared(from, *at) as f64).sqrt() as i64;
                if current.is_some_and(|c| c != *owner) {
                    score += 60;
                }
                if fort(*kind) && !rams {
                    score += 120;
                }
                match kind {
                    B::TownCenter if rams => score -= 30,
                    B::Barracks | B::Stable | B::ArcheryRange => score -= 10,
                    B::House | B::LumberCamp | B::MiningCamp | B::Mill if early => score -= 15,
                    _ => {}
                }
                (score, **id)
            })
            .map(|(id, _)| *id)
    }

    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        army: &[Unit],
        rams: &[EntityId],
        fighters: Vec<EntityId>,
    ) {
        // Where the body of the host is.
        let mut xs: Vec<i32> = army.iter().map(|u| u.tile().x).collect();
        let mut ys: Vec<i32> = army.iter().map(|u| u.tile().y).collect();
        xs.sort_unstable();
        ys.sort_unstable();
        let centre = TileCoord::new(xs[xs.len() / 2], ys[ys.len() / 2]);
        if self.war.target.is_none_or(|t| !self.war.known.contains_key(&t) || self.bad_foes.contains_key(&t)) {
            self.war.target = self.choose(turn, centre);
        }
        let Some(target) = self.war.target else {
            self.search(turn, home, fighters);
            return;
        };
        let (_, kind, at) = self.war.known[&target];
        if !self.due("campaign", turn.now, 4 * turn.hz) {
            return;
        }
        let at_gate = fighters.len() > 0
            && army.iter().filter(|u| near(u.tile(), at, 14)).count() * 3 > army.len();
        let visible = turn.world.building(target).is_some_and(|b| b.visible);
        if visible {
            for &ram in rams.iter().take(8) {
                if army.iter().any(|u| {
                    u.id() == ram && near(u.tile(), at, 25) && u.state.attack_target.is_none()
                }) {
                    self.send(turn, Order::Attack { unit: ram, target }, Ask::Foe(target));
                }
            }
        }
        let far_rams: Vec<EntityId> = army
            .iter()
            .filter(|u| rams.contains(&u.id()) && !(visible && near(u.tile(), at, 25)))
            .filter(|u| u.idle())
            .map(|u| u.id())
            .collect();
        if !far_rams.is_empty() {
            self.march(turn, far_rams, at);
        }
        if at_gate {
            // Hands without an enemy soldier in front of them break the walls of the town.
            let enemies: Vec<TileCoord> = turn
                .foes
                .iter()
                .filter(|e| near(e.tile(), at, 16))
                .map(|e| e.tile())
                .collect();
            let free: Vec<&Unit> = army
                .iter()
                .filter(|u| {
                    !rams.contains(&u.id())
                        && near(u.tile(), at, 12)
                        && u.state.attack_target.is_none()
                        && !enemies.iter().any(|e| near(*e, u.tile(), 5))
                })
                .collect();
            if visible && (!fort(kind) || rams.len() < 2) {
                for u in free.iter().take(40) {
                    self.send(turn, Order::Attack { unit: u.id(), target }, Ask::Foe(target));
                }
            } else {
                let idle: Vec<EntityId> = free.iter().filter(|u| u.idle()).map(|u| u.id()).collect();
                if !idle.is_empty() {
                    self.march(turn, idle, at);
                }
            }
        }
        // The rest walk on, in one body: the vanguard waits for the tail.
        let lead = army
            .iter()
            .filter(|u| !rams.contains(&u.id()) && near(u.tile(), centre, 14))
            .count();
        let together = lead * 3 >= fighters.len() * 2 || near(centre, at, 25);
        let goal = if together { at } else { centre };
        let walkers: Vec<EntityId> = army
            .iter()
            .filter(|u| {
                !rams.contains(&u.id())
                    && !near(u.tile(), at, 12)
                    && u.state.attack_target.is_none()
                    && (u.idle() || !together || turn.now % (20 * turn.hz) < 4 * turn.hz)
            })
            .map(|u| u.id())
            .collect();
        if !walkers.is_empty() {
            self.march(turn, walkers, goal);
        }
    }

    /// Nothing known: look where nobody has looked, then where nobody looks now.
    fn search(&mut self, turn: &mut Turn<'_>, home: TileCoord, fighters: Vec<EntityId>) {
        if !self.due("search", turn.now, 25 * turn.hz) {
            return;
        }
        let spot = self.unseen(turn, home);
        self.march(turn, fighters, spot);
    }

    fn unseen(&mut self, turn: &Turn<'_>, home: TileCoord) -> TileCoord {
        let (w, h) = turn.world.map_size();
        let mut spots = Vec::new();
        for y in 0..8 {
            for x in 0..8 {
                spots.push(TileCoord::new(w * (2 * x + 1) / 16, h * (2 * y + 1) / 16));
            }
        }
        spots.sort_by_key(|s| {
            (
                turn.world.visibility(*s) as u8,
                distance_squared(*s, home),
            )
        });
        self.war.probe += 1;
        spots[(self.war.probe as usize / 2) % 12.min(spots.len())]
    }

    fn march(&mut self, turn: &mut Turn<'_>, units: Vec<EntityId>, to: TileCoord) {
        let (w, h) = turn.world.map_size();
        let mut to = TileCoord::new(to.x.clamp(2, w - 3), to.y.clamp(2, h - 3));
        // A building or a tree is no place to stand: go to a free tile beside it.
        'found: for ring in 0..6 {
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)] {
                let t = TileCoord::new(to.x + dx * ring, to.y + dy * ring);
                if turn.world.passable(t) == Some(true)
                    && !turn.buildings.iter().any(|b| b.footprint().contains(t))
                {
                    to = t;
                    break 'found;
                }
            }
        }
        for group in units.chunks(200) {
            self.send(
                turn,
                Order::FormationMove {
                    units: group.to_vec(),
                    formation: Formation::Staggered,
                    to,
                    queued: false,
                    attack_move: true,
                },
                Ask::Other,
            );
        }
    }

    /// Villagers near a raid go under the nearest roof, and come out when it has passed.
    fn shelter(&mut self, turn: &mut Turn<'_>, spots: &[TileCoord]) {
        let roofs: Vec<(EntityId, TileCoord, usize)> = turn
            .buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Castle | B::WatchTower))
            .map(|b| {
                let room = usize::from(b.garrison_capacity()).saturating_sub(b.garrison().len());
                (b.id(), b.center(), room)
            })
            .collect();
        if spots.len() >= 2 && self.war.soldiers < spots.len() * 2 {
            if !self.due("bell", turn.now, 4 * turn.hz) {
                return;
            }
            let mut room: Vec<_> = roofs.clone();
            let flee: Vec<(EntityId, TileCoord)> = turn
                .villagers()
                .filter(|v| spots.iter().any(|s| near(*s, v.tile(), 9)))
                .map(|v| (v.id(), v.tile()))
                .take(30)
                .collect();
            for (unit, at) in flee {
                let roof = room
                    .iter_mut()
                    .filter(|r| r.2 > 0 && near(r.1, at, 22))
                    .min_by_key(|r| distance_squared(r.1, at));
                if let Some(r) = roof {
                    r.2 -= 1;
                    let building = r.0;
                    self.war.sheltered = true;
                    self.town.threatened.push(at);
                    self.send(turn, Order::Garrison { unit, building }, Ask::Other);
                }
            }
        } else if spots.is_empty() && self.war.sheltered && self.due("unbell", turn.now, 15 * turn.hz) {
            self.war.sheltered = false;
            for (building, _, _) in roofs {
                if turn
                    .world
                    .building(building)
                    .is_some_and(|b| !b.garrison().is_empty())
                {
                    self.send(turn, Order::Ungarrison { building, unit: None }, Ask::Other);
                }
            }
        }
    }

    /// The first Scout explores by itself; later a lone rider keeps looking at the realms.
    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord) {
        if !self.due("scout", turn.now, 20 * turn.hz) {
            return;
        }
        let scout = turn
            .units
            .iter()
            .find(|u| u.kind() == U::Scout || (u.state.can_auto_scout && u.kind() != U::Villager && turn.second < 300));
        if let Some(s) = scout {
            if !s.state.auto_scout && s.state.can_auto_scout {
                let unit = s.id();
                self.send(turn, Order::AutoScout { unit, enabled: true }, Ask::Other);
            } else if !s.state.can_auto_scout && s.idle() {
                let spot = self.unseen(turn, home);
                let unit = s.id();
                self.send(turn, Order::Move { unit, to: spot }, Ask::Other);
            }
        }
    }
}
