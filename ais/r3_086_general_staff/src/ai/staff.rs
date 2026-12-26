//! The staff: when a General is raised, what he recruits, and which front he leads.
//!
//! How the engine treats him decides everything here. At birth he adopts every idle soldier within
//! 24 tiles who never had an order from us; later only what he buys with his own Train button joins.
//! So recruits are rallied beside the Castle and left alone. An order that names the General alone
//! leads his whole army, an order that names one of his men without him takes that man away for ever.
use super::war::{Host, mean, stuck, trains};
use super::{Ai, Ask, Turn, gap, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Formation, Order, RallyTarget, TileCoord, Unit,
    UnitKind as U, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Command {
    pub(super) front: Host,
    deployed: bool,
    /// How many men marched out.
    strength: usize,
    /// Goal, focused building and tick of the last order.
    last: Option<(TileCoord, Option<EntityId>, u64)>,
    check: u64,
    mix_after: u64,
    /// Until when a beaten army walks home without turning round.
    beaten: u64,
}

#[derive(Default)]
pub struct Staff {
    pub(super) officers: BTreeMap<EntityId, Command>,
    /// Soldiers we ordered by hand: no General can ever adopt them.
    pub(super) sworn: BTreeSet<EntityId>,
    /// The General at home whose Train button is pressed.
    pub(super) depot: Option<EntityId>,
    /// Where new soldiers gather.
    pub(super) muster: Option<TileCoord>,
    rallied: BTreeMap<EntityId, TileCoord>,
    pub(super) raised: usize,
    marches: usize,
    /// How many soldiers wait at the muster for a commander.
    pub(super) pool: usize,
}

impl Staff {
    pub fn describe(&self) -> String {
        let fronts: Vec<String> = self
            .officers
            .values()
            .map(|c| format!("{} at {:?} victim {:?}", if c.deployed { "front" } else { "home" }, c.front.place, c.front.victim))
            .collect();
        format!("generals raised {} marches {} pool {} sworn {} | {} |", self.raised, self.marches, self.pool, self.sworn.len(), fronts.join(" | "))
    }
}

impl Ai {
    /// New soldiers walk to the Castle that raises Generals, without an order of ours.
    pub fn rally(&mut self, turn: &mut Turn<'_>, home: TileCoord, buildings: &[Building]) {
        if !self.due("rally", turn.now, 3 * turn.hz) {
            return;
        }
        let castle = buildings
            .iter()
            .filter(|b| b.kind() == B::Castle && b.complete())
            .min_by_key(|b| (distance_squared(b.center(), home), b.id()))
            .map(Building::center);
        let at = match castle {
            Some(c) => toward(c, home, 6),
            None => {
                let foe = self
                    .known
                    .values()
                    .map(super::Known::center)
                    .min_by_key(|k| (distance_squared(*k, home), *k));
                foe.map_or(home, |f| toward(home, f, 7))
            }
        };
        // A post that moves with each new sighting would send everybody walking.
        let old = self.staff.muster;
        let keep = old.is_some_and(|m| near(m, castle.unwrap_or(home), if castle.is_some() { 11 } else { 14 }));
        if !keep {
            self.staff.muster = Some(self.standable(turn.world, at));
        }
        let Some(muster) = self.staff.muster else { return };
        let mut sent = 0;
        for b in buildings.iter().filter(|b| {
            b.complete()
                && matches!(
                    b.kind(),
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop | B::Castle
                )
        }) {
            if sent < 6
                && self.staff.rallied.get(&b.id()) != Some(&muster)
                && let Ok(spot) = aoe_sdk::WorldPosition::from_tile_center(muster)
            {
                sent += 1;
                self.staff.rallied.insert(b.id(), muster);
                let target = RallyTarget::Ground(spot);
                self.send(turn, Order::SetRally { building: b.id(), target }, Ask::Other("rally"));
            }
        }
    }

    /// The next General: his price is put aside as soon as enough men wait for him.
    /// Returns whether the town is saving for one.
    pub fn commission(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        buildings: &[Building],
        soldiers: usize,
        workers: usize,
        calm: bool,
    ) -> bool {
        let generals = turn.world.my_units(Some(U::General));
        self.staff.officers.retain(|id, _| generals.iter().any(|g| g.id() == *id && g.alive()));
        let officers = &self.staff.officers;
        let waiting: Vec<(usize, EntityId, bool)> = generals
            .iter()
            .filter(|g| near(home, g.tile(), 48))
            .filter(|g| !officers.get(&g.id()).is_some_and(|c| c.deployed))
            .filter_map(|g| {
                let a = g.general()?;
                let offices = a.squads.iter().flatten().count();
                let n = usize::from(a.army_size) + usize::from(a.queued);
                Some((n, g.id(), n < 120 && !(offices == 10 && n >= 80)))
            })
            .collect();
        self.staff.depot = waiting.iter().filter(|w| w.2).max().map(|w| w.1);
        let limit = match workers {
            0..=64 => 1,
            65..=99 => 2,
            100..=149 => 3,
            _ => 4 + soldiers / 150,
        }
        .min(7);
        let queued =
            buildings.iter().any(|b| b.state.queued_units().any(|k| k == U::General));
        // A General at home with room fills his own army first, unless a crowd waits for another.
        // Nobody at home who recruits: he fills his army himself, so he need not find one.
        let crowd = if generals.is_empty() { 0 } else { 16 };
        // Bought at minute 37 he cost the town its growth, and he had nobody worth leading.
        let green = self.staff.raised == 0 && (workers < 70 || soldiers < 18);
        if queued
            || green
            || generals.len() >= limit
            || self.staff.pool < crowd
            || (self.staff.depot.is_some() && self.staff.pool < 50)
        {
            return false;
        }
        let muster = self.staff.muster.unwrap_or(home);
        // The price is gathered while the walls of the first Castle still grow.
        let Some(castle) = buildings
            .iter()
            .filter(|b| b.kind() == B::Castle && b.state.progress_permille >= 400)
            .min_by_key(|b| (!b.complete(), distance_squared(b.center(), muster), b.id()))
        else {
            return false;
        };
        let cost = turn.unit_cost(U::General);
        if castle.complete() && castle.state.production_queue.len() < 2 && turn.pay(cost) {
            self.staff.raised += 1;
            eprintln!("{}s General {} for {} men", turn.world.seconds(), self.staff.raised, self.staff.pool);
            let order = Order::Train { building: castle.id(), kind: U::General };
            self.send(turn, order, Ask::Other("general"));
            return false;
        }
        if calm {
            // While the gold is far away the food still feeds Skirmishers, pikes and light riders.
            if turn.bank.gold * 2 >= cost.gold {
                turn.save(cost);
            } else {
                turn.bank.gold = 0;
            }
        }
        calm
    }

    /// Every General in turn: recruit at home, answer an alarm, or lead his front.
    pub(super) fn direct(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        mut armies: BTreeMap<EntityId, Vec<Unit>>,
        enemies: &[Unit],
        alarm: Option<(f64, TileCoord, u64)>,
        guard: f64,
    ) {
        let world = turn.world;
        let generals = world.my_units(Some(U::General));
        if generals.is_empty() {
            return;
        }
        // Who answers a raid the home guard cannot beat: the nearest army strong enough.
        let relief = alarm.filter(|(danger, _, _)| *danger > guard * 0.7).and_then(|(danger, at, _)| {
            generals
                .iter()
                .filter(|g| g.general().is_some_and(|a| a.army_size >= 6))
                .filter(|g| near(g.tile(), at, if danger > 24.0 { 130 } else { 60 }))
                .min_by_key(|g| (distance_squared(g.tile(), at), g.id()))
                .map(Unit::id)
        });
        for g in generals {
            let Some(a) = g.general() else { continue };
            let id = g.id();
            let troops = armies.remove(&id).unwrap_or_default();
            let mut cmd = self.staff.officers.remove(&id).unwrap_or_default();
            if turn.now >= cmd.mix_after {
                cmd.mix_after = turn.now + 4 * turn.hz;
                self.recruit(turn, id, &a);
            }
            if turn.now >= cmd.check {
                cmd.check = turn.now + turn.hz + turn.hz / 2;
                let near_alarm = alarm.filter(|_| relief == Some(id));
                self.lead(turn, home, &g, &troops, &mut cmd, enemies, near_alarm);
            }
            self.staff.officers.insert(id, cmd);
        }
    }

    /// Sliders and the Train button. A role above its share gets zero: a slider that is not zero
    /// can fill every queue of its building.
    fn recruit(&mut self, turn: &mut Turn<'_>, id: EntityId, a: &aoe_sdk::GeneralStatus) {
        let enabled = Some(id) == self.staff.depot;
        if enabled {
            let [foot, bow, heavy, siege, light] = a.counts.map(usize::from);
            let n = usize::from(a.army_size);
            let bank = turn.bank;
            let (riders, bows, _) = self.foes_seen();
            let knights = self.riders.unwrap_or(false);
            let poor = bank.gold < 100;
            let foot_share = if riders > bows + 6 { 3 } else { 5 };
            let mix = [
                if self.planks_gone {
                    60
                } else if foot * foot_share > n + 10 && !poor {
                    0
                } else {
                    30
                },
                if knights && bow * 2 > n + 8 { 0 } else { 35 },
                if !knights || poor { 0 } else { 40 },
                // Too early the Castle fills this share with Petards.
                if n < 30 || siege >= (3 + n / 25).min(8) { 0 } else { 15 },
                if self.planks_gone {
                    40
                } else if light * 4 > n + 8 && !(poor && bank.food > 800) {
                    0
                } else {
                    10
                },
            ];
            if mix != [0; 5] && a.mix != mix {
                self.send(turn, Order::GeneralMix { unit: id, mix }, Ask::Other("mix"));
            }
        }
        if a.training != enabled {
            self.send(turn, Order::GeneralTrain { unit: id, enabled }, Ask::Other("recruit"));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lead(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        g: &Unit,
        troops: &[Unit],
        cmd: &mut Command,
        enemies: &[Unit],
        alarm: Option<(f64, TileCoord, u64)>,
    ) {
        let world = turn.world;
        let id = g.id();
        let n = troops.len();
        // A real soldier's tile: the mean of an army may lie in a forest or a river.
        let middle = if n == 0 { g.tile() } else { mean(troops) };
        let at = troops
            .iter()
            .map(Unit::tile)
            .min_by_key(|t| (distance_squared(*t, middle), *t))
            .unwrap_or(g.tile());
        cmd.front.place = Some(at);
        let muster = self.staff.muster.unwrap_or(home);
        let armed: Vec<Unit> = enemies
            .iter()
            .filter(|e| e.is_military() && near(e.tile(), at, 20))
            .copied()
            .collect();
        let theirs = self.worth(&armed);
        let gathered: Vec<Unit> =
            troops.iter().filter(|u| near(u.tile(), at, 30)).copied().collect();
        let ours = self.worth(&gathered) + 6.0;
        let all = self.worth(troops) + 6.0;

        if turn.now < cmd.beaten {
            if !near(at, muster, 16) {
                self.dispatch(turn, cmd, id, muster, None, false);
                return;
            }
            cmd.beaten = 0;
        }
        // An army that is worn out goes back to the Castle and fills up there.
        let spent = cmd.deployed && n < (cmd.strength * 3 / 10).max(10);
        let outmatched = cmd.deployed && theirs > 8.0 && ours + (all - ours) * 0.5 < 0.62 * theirs;
        if spent || outmatched {
            eprintln!("{}s General falls back with {n} of {}, {ours:.0} against {theirs:.0}", world.seconds(), cmd.strength);
            if let Some(victim) = cmd.front.victim {
                self.war.feared.insert(victim, turn.now + 360 * turn.hz);
            }
            cmd.deployed = false;
            cmd.front = Host { place: Some(at), ..Host::default() };
            cmd.beaten = turn.now + 150 * turn.hz;
            cmd.last = None;
            self.dispatch(turn, cmd, id, muster, None, false);
            return;
        }
        if let Some((_, post, _)) = alarm {
            self.dispatch(turn, cmd, id, post, None, true);
            return;
        }
        let others: Vec<u64> = self
            .staff
            .officers
            .values()
            .filter_map(|o| o.front.victim)
            .chain(self.war.hosts.iter().filter_map(|h| h.victim))
            .collect();
        if !cmd.deployed {
            let next = self.next_victim(turn, at, home, &others);
            let foe = next.map_or(0.0, |v| self.foe_strength(Some(v)));
            // What beat a realm at minute 35 is eaten at minute 70: armies grow with the clock.
            let minutes = world.seconds() as f64 / 60.0;
            // Forty men who marched at minute 40 died to a man, and the town after them: until then
            // the army at the Castle is the best shield the town has.
            let need = (60.0 + 6.0 * self.staff.marches.min(6) as f64).max(minutes.min(100.0) * 1.6);
            let full = Some(id) != self.staff.depot && n >= 60;
            let rams = g.general().map_or(0, |a| a.counts[3]);
            let quiet = self.war.alarm.is_none_or(|(_, _, t)| turn.now > t + 15 * turn.hz);
            if quiet
                && n >= 40
                && (all > need && (rams >= 2 || all > need * 1.35) || full)
                && all > 1.5 * foe
                && (next.is_some() || all > 1.5 * need)
            {
                self.staff.marches += 1;
                cmd.deployed = true;
                cmd.strength = n;
                cmd.front = Host { victim: next, heart: turn.now, place: Some(at), ..Host::default() };
                cmd.last = None;
                eprintln!("{}s a General marches with {n} ({all:.0}) at {next:?} ({foe:.0} seen)", world.seconds());
            } else {
                if !near(at, muster, 22) || !near(g.tile(), muster, 30) {
                    self.dispatch(turn, cmd, id, muster, None, true);
                }
                return;
            }
        }
        cmd.strength = cmd.strength.max(n);
        self.keep_victim(turn, &mut cmd.front, &others, at, home);
        // Soldiers in the way come before any wall.
        if theirs > 3.0 && theirs > ours * 0.05 {
            // An army told to break a wall does not strike back: that order ends at once.
            if cmd.last.is_some_and(|(_, focus, _)| focus.is_some()) {
                cmd.last = None;
            }
            let foe = mean(&armed);
            let close = armed.iter().map(Unit::tile).min_by_key(|t| (distance_squared(*t, foe), *t));
            if let Some(to) = close {
                self.dispatch(turn, cmd, id, to, None, true);
            }
            return;
        }
        let Some((target, k)) = self.choose(&cmd.front, at, true) else {
            self.hunt(turn, cmd, id, at);
            return;
        };
        cmd.front.target = Some(target);
        let spot = k.center();
        let far = gap(at, spot);
        let fighting = troops.iter().filter(|u| u.state.attack_target.is_some()).count();
        if stuck(&mut cmd.front, turn, target, far as i64, fighting * 4 > n.max(1)) {
            eprintln!("{}s General stalled at {at:?} before {:?} {spot:?}", world.seconds(), k.kind);
            self.bad_targets.insert(target, turn.now + 200 * turn.hz);
            self.bridge(turn, at, spot);
            if let Some(victim) = cmd.front.victim.take() {
                self.war.feared.insert(victim, turn.now + 300 * turn.hz);
            }
            cmd.last = None;
            return;
        }
        if world.land_known(at)
            && !world.land_reachable(at, self.standable(world, toward(spot, at, 6)))
        {
            self.bridge(turn, at, spot);
        }
        let shown = world.building(target).is_some_and(|b| b.visible);
        if shown && far <= 17.0 {
            self.dispatch(turn, cmd, id, spot, Some(target), true);
        } else {
            let side = k.area.width().max(k.area.height()) / 2 + 3;
            self.dispatch(turn, cmd, id, toward(spot, at, side), None, true);
        }
    }

    /// Nothing left that stands: the last Villagers, then the unseen parts of the map.
    fn hunt(&mut self, turn: &mut Turn<'_>, cmd: &mut Command, id: EntityId, at: TileCoord) {
        let victim = cmd.front.victim;
        let prey = self
            .war
            .prey
            .values()
            .filter(|(who, _, _)| victim.is_none() || Some(*who) == victim)
            .map(|(_, t, _)| *t)
            .min_by_key(|t| (distance_squared(*t, at), *t));
        if let Some(to) = prey {
            self.dispatch(turn, cmd, id, to, None, true);
            return;
        }
        let arrived = cmd
            .last
            .is_none_or(|(to, _, t)| near(at, to, 12) || turn.now > t + 100 * turn.hz);
        if arrived && let Some(to) = self.unseen(turn, at) {
            cmd.last = None;
            self.dispatch(turn, cmd, id, to, None, true);
        }
    }

    /// One order to the General leads everybody. The same goal is not told again for half a minute.
    fn dispatch(
        &mut self,
        turn: &mut Turn<'_>,
        cmd: &mut Command,
        id: EntityId,
        goal: TileCoord,
        focus: Option<EntityId>,
        fight: bool,
    ) {
        if let Some((to, last, t)) = cmd.last {
            let since = turn.now - t;
            let same = last == focus && near(to, goal, 6);
            if since < 3 * turn.hz || (same && since < 25 * turn.hz) {
                return;
            }
        }
        cmd.last = Some((goal, focus, turn.now));
        if let Some(target) = focus {
            let order = Order::AttackSelection { units: vec![id], target };
            self.send(turn, order, Ask::Raze(target));
            return;
        }
        let to = self.standable(turn.world, goal);
        let from = cmd.front.place.unwrap_or(to);
        let to = self.reach(turn, from, to, goal);
        let order = Order::FormationMove {
            units: vec![id],
            formation: Formation::Line,
            to,
            queued: false,
            attack_move: fight,
        };
        self.send(turn, order, Ask::Goal(to));
    }

    /// Whether anything we know of can still train units, for the lookouts.
    pub(super) fn blind(&self) -> bool {
        !self.known.iter().any(|(id, k)| trains(k.kind) && !self.bad_target(*id))
    }
}
