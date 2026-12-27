//! A market is an address even in the fog. Use it for trade, choosing a
//! partner for a joint campaign, and marching in before we declare war.
//! Roll call and looking at the targets of foreign soldiers inspired by r3_108.
use super::{Ai, Ask, Turn, gap, near, trains};
use aoe_sdk::{
    AllianceOffer, BuildingKind as B, DiplomacyMessage as Message, DiplomaticStance as Stance,
    EntityId, Order, PlayerId, TileCoord, UnitKind as U, World, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub struct Visit {
    pub player: PlayerId,
    pub at: TileCoord,
    pub until: u64,
    pub needed: usize,
}

#[derive(Default)]
pub struct Pact {
    seats: BTreeSet<PlayerId>,
    roll: u16,
    wars: BTreeSet<PlayerId>,
    reply_at: BTreeMap<PlayerId, u64>,
    pub breach: u64,
    allies: BTreeSet<PlayerId>,
    log: u64,
    markets: BTreeMap<PlayerId, TileCoord>,
    // Each signal expires independently, so a raid does not renew an old request.
    help: BTreeMap<u64, u64>,
    busy: BTreeMap<u64, u64>,
    invader: BTreeMap<u64, u64>,
    asked: BTreeMap<(PlayerId, PlayerId), u64>,
    pub visit: Option<Visit>,
    failed: BTreeMap<PlayerId, u64>,
    pub war_goal: Option<(u64, TileCoord, u64)>,
    routes: BTreeMap<EntityId, (TileCoord, u64)>,
    road_closed: u64,
}

impl Pact {
    pub fn opportunity(&self, who: u64, now: u64) -> f64 {
        let signal = |map: &BTreeMap<u64, u64>, bonus| {
            if map.get(&who).is_some_and(|t| *t > now) { bonus } else { 0.0 }
        };
        let committed = self.war_goal.is_some_and(|(v,_,t)| who == v && now < t);
        signal(&self.help, 35.0) + signal(&self.busy, 42.0) + signal(&self.invader, 52.0)
            + if committed { 200.0 } else { 0.0 }
    }

    pub fn friends(&self) -> usize { self.allies.len() }

    pub fn duel(&self) -> bool {
        self.roll == u16::MAX && self.seats.len() < 2 && self.allies.is_empty()
    }

    pub fn lost_cart(&mut self, now: u64, hz: u64, id: EntityId) {
        self.routes.remove(&id);
        self.road_closed = now + 150 * hz;
    }
}

impl Ai {
    pub fn verdict(&mut self, seat: PlayerId, fine: bool) {
        if fine { self.pact.seats.insert(seat); }
    }

    pub fn has_strangers(&self) -> bool {
        self.pact.seats.iter().any(|s| !self.owners.contains(s))
    }

    fn offer(&mut self, turn: &mut Turn<'_>, player: PlayerId) {
        if !self.pact.wars.contains(&player) {
            self.send(turn, Order::Diplomacy { player, stance: Stance::Ally }, Ask::Offer(player));
        }
    }

    // In a two-seat match even an accepted pact would be a liability.
    // Ask seats 2 and up before either 0 or 1. Stop after the last block.
    fn introduce(&mut self, turn: &mut Turn<'_>, me: PlayerId) {
        let start = self.pact.roll.max(2);
        if start > 2 {
            let many = me.0 >= 2 || !self.pact.seats.is_empty();
            if start == 14 && many {
                for id in 0..2 {
                    if me != PlayerId(id) { self.offer(turn, PlayerId(id)); }
                }
            }
            if !many {
                self.pact.seats.insert(PlayerId(1 - me.0));
            }
            if start >= 206 || start > 2 + me.0.max(self.pact.seats.last().map_or(0, |p| p.0)) {
                self.pact.roll = u16::MAX;
                return;
            }
        }
        for id in start..start + 12 {
            if me != PlayerId(id) { self.offer(turn, PlayerId(id)); }
        }
        self.pact.roll = start + 12;
    }

    pub fn run_pact(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        let Some(me) = world.me() else { return };
        if self.pact.roll != u16::MAX {
            self.introduce(turn, me);
            return;
        }
        if self.pact.duel() { return; }
        let victim = self.war.victims().first().copied();
        let wanted = victim.and_then(|v| self.owners.get(v as usize).copied());
        if let Some(view) = world.diplomacy() {
            // We never set unilateral Neutral. A broken pact leaves even our
            // towers silent until we declare hostility ourselves.
            for seat in &view.seats {
                let player = seat.player;
                if seat.stance == Stance::Neutral
                    && self.pact.reply_at.get(&player).is_none_or(|t| *t <= now)
                {
                    if self.pact.wars.insert(player) {
                        let owner = self.owner_index(player);
                        self.pact.invader.insert(owner, now + 300 * hz);
                        self.pact.breach = now + 35 * hz;
                        self.timers.remove("map");
                        eprintln!("{}s war declared on us by {player:?}", world.seconds());
                    }
                    self.pact.reply_at.insert(player, now + 6 * hz);
                    self.send(turn, Order::Diplomacy { player, stance: Stance::Enemy }, Ask::Other("counterwar"));
                }
            }
            if !self.due("treaties", now, 3 * hz) { return; }
            let mut allies = BTreeSet::new();
            for seat in &view.seats {
                let player = seat.player;
                if player == me { continue; }
                if seat.stance == Stance::Ally {
                    if self.pact.wars.contains(&player) { continue; }
                    allies.insert(player);
                    if !self.pact.allies.contains(&player) {
                        let who = self.owner_index(player);
                        self.war.forgive(who);
                        self.known.retain(|_, k| k.owner != who);
                    }
                } else if seat.offer == AllianceOffer::Received && wanted != Some(player)
                    && self.pact.reply_at.get(&player).is_none_or(|t| *t <= now)
                {
                    self.pact.reply_at.insert(player, now + 30 * hz);
                    self.offer(turn, player);
                }
            }
            self.pact.allies = allies;
            self.pact.markets.clear();
            for market in &view.markets {
                if market.kind == B::Market && self.pact.allies.contains(&market.player) {
                    self.pact.markets.entry(market.player).or_insert(market.tile);
                }
            }
            let last = self.pact.log;
            for e in view.log.iter().filter(|e| e.id > last).take(16) {
                self.pact.log = e.id;
                if e.to != me { continue; }
                if e.message == Message::Surrender {
                    let who = self.owner_index(e.from);
                    self.known.retain(|_, k| k.owner != who);
                    self.war.forgive(who);
                    if self.pact.war_goal.is_some_and(|g| g.0 == who) { self.pact.war_goal = None; }
                    continue;
                }
                if !e.message.replyable() { continue; }
                let friend = self.pact.allies.contains(&e.from);
                let accepted = match e.message {
                    Message::RequestStance(Stance::Ally) =>
                        !self.pact.wars.contains(&e.from) && Some(e.from) != wanted,
                    Message::AttackPlayer(p) if friend && p != me && view.stance(p) == Stance::Enemy => {
                        let owner = self.owner_index(p);
                        self.pact.help.insert(owner, now + 240 * hz);
                        victim == Some(owner)
                    }
                    Message::HoldOffensive if friend => victim.is_none(),
                    _ => false,
                };
                let message = Message::Reply { request: e.id, accepted };
                self.send(turn, Order::DiplomacyMessage { player: e.from, message }, Ask::Other("reply"));
            }
        }
        if self.due("frontiers", now, 5 * hz) {
            let mut raids = BTreeMap::new();
            for u in turn.view.foes.iter().filter(|u| u.is_military()).take(384) {
                if self.towns.iter().any(|t| near(u.tile(), *t, 26)) {
                    *raids.entry(u.owner()).or_insert(0) += 1;
                }
                if let Some(id) = u.state.attack_target {
                    let other = world.unit(id).map(|p| p.owner()).or_else(|| world.building(id).map(|b| b.owner()));
                    if let Some(p) = other.filter(|p| *p != me && *p != u.owner()) {
                        for side in [p, u.owner()] {
                            let who = self.owner_index(side);
                            self.pact.busy.insert(who, now + 130 * hz);
                        }
                    }
                }
            }
            for (p,n) in raids {
                if n >= 4 {
                    let who = self.owner_index(p);
                    self.pact.invader.insert(who, now + 180 * hz);
                }
            }
        }
        if self.due("concert", now, 30 * hz) {
            let victim = victim.or_else(|| self.pact.invader.iter()
                .filter(|(_, t)| **t > now).max_by_key(|(_,t)| **t).map(|(p,_)| *p));
            if let Some(id) = victim && let Some(&enemy) = self.owners.get(id as usize)
                && !self.pact.allies.contains(&enemy)
            {
                let at = self.known.values().find(|k| k.owner == id && k.kind == B::TownCenter)
                    .map(|k| k.center()).or(self.home);
                let mut allies = self.pact.allies.iter().copied().collect::<Vec<_>>();
                allies.sort_by_key(|p| self.pact.markets.get(p).zip(at)
                    .map_or(i64::MAX, |(t, a)| distance_squared(*t, a)));
                for player in allies.into_iter().take(4) {
                    if self.pact.asked.get(&(player,enemy)).is_some_and(|t| *t > now) { continue; }
                    self.pact.asked.insert((player, enemy), now + 210 * hz);
                    let message = Message::AttackPlayer(enemy);
                    self.send(turn, Order::DiplomacyMessage { player, message }, Ask::Other("joint war"));
                }
            }
        }
    }

    // When the effective frontier has moved beyond the closest friend we
    // can open a shorter campaign, but first put the host on his doorstep.
    pub fn invitation(&self, turn: &Turn<'_>, base: TileCoord, n: usize) -> Option<Visit> {
        if self.pact.markets.is_empty() || self.pact.war_goal.is_some_and(|g| g.2 > turn.now)
            || n < 68 || self.worker_losses.len() > 2 { return None; }
        let close = self.known.iter().filter(|(id,k)| trains(k.kind) && !self.bad_target(**id)
            && !self.war.feared(k.owner, turn.now))
            .map(|(_,k)| gap(base, k.center())).fold(f64::INFINITY, f64::min);
        let (player, at) = self.pact.markets.iter()
            .filter(|(p,_)| self.pact.failed.get(*p).is_none_or(|t| *t <= turn.now))
            .min_by_key(|(p,t)| (distance_squared(**t,base), **p))?;
        let d = gap(base,*at);
        if close < 95.0 || close < d * 1.4 || (close.is_finite() && n < 145) { return None; }
        Some(Visit { player: *player, at: *at, until: turn.now + (130 + d as u64 * 2) * turn.hz,
            needed: (n * 2 / 5).clamp(34, 210) })
    }

    pub fn end_visit(&mut self, turn: &mut Turn<'_>, visit: Visit, ready: bool) -> Option<u64> {
        self.pact.visit = None;
        let player = visit.player;
        self.pact.failed.insert(player, turn.now + 600 * turn.hz);
        if !ready || !self.pact.allies.contains(&player) { return None; }
        self.pact.wars.insert(player);
        let id = self.owner_index(player);
        self.pact.war_goal = Some((id, visit.at, turn.now + 240 * turn.hz));
        self.pact.breach = turn.now + 40 * turn.hz;
        self.timers.remove("map");
        self.war.rally_to_market(visit.at, turn.now + 180 * turn.hz);
        self.send(turn, Order::Diplomacy { player, stance: Stance::Enemy }, Ask::Other("ambush"));
        eprintln!("{}s surprise at {player:?} {:?}", turn.world.seconds(), visit.at);
        Some(id)
    }

    pub fn spare_friends(&mut self, world: &World) {
        if let Some(view) = world.diplomacy() {
            self.known.retain(|_,k| self.owners.get(k.owner as usize)
                .is_none_or(|p| view.stance(*p) != Stance::Ally));
        }
    }

    // Test a route with two carts. Expand only once a cart has reached
    // the other end. A cart killed in transit suspends new investment.
    pub fn caravans(&mut self, turn: &mut Turn<'_>, count: usize, saving: bool) {
        let (now, hz) = (turn.now, turn.hz);
        if self.pact.markets.is_empty() || count < 60 || !self.due("routes", now, 5*hz) { return; }
        let Some(home) = turn.view.buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else { return };
        let dest = self.pact.markets.iter()
            .filter(|(p,t)| self.pact.visit.is_none_or(|v| &v.player != *p)
                && !near(home.center(), **t, 55) && !self.deadly.iter().any(|(x,_)| near(*x, **t, 30)))
            .max_by_key(|(_, t)| distance_squared(home.center(), **t).min(180*180));
        let Some((&player,&at)) = dest else { return };
        let carts: Vec<_> = turn.view.units.iter().filter(|u| u.kind() == U::TradeCart).collect();
        if carts.iter().any(|u| near(u.tile(), at, 9)) {
            self.timers.insert("road", now + 450 * hz);
        }
        let open = self.timers.get("road").is_some_and(|until| *until > now);
        for u in &carts {
            let unit = u.id();
            if let Some((goal, since)) = self.pact.routes.get(&unit)
                && self.pact.markets.values().any(|t| *t == *goal)
                && (!u.idle() || now < *since + 120 * hz) { continue; }
            self.pact.routes.insert(unit, (at, now));
            self.send(turn, Order::AlliedTrade { unit, tile: at }, Ask::Other("caravan"));
        }
        let limit = if open { (count/10).min(30) } else { 2 };
        let kind = U::TradeCart;
        let price = turn.unit_cost(kind);
        if carts.len() < limit && home.idle() && !saving && self.pact.road_closed <= now
            && self.men.len() >= 26 && turn.bank.wood > price.wood + 240
            && turn.bank.gold > price.gold + 100 && self.war.alarm_now(now,hz) < 6.0
            && turn.world.civilisation().is_none_or(|c| c.has_training(B::Market, |u| u == kind))
            && turn.pay(price)
        {
            if carts.is_empty() { eprintln!("{}s caravan to {player:?}", turn.world.seconds()); }
            self.send(turn, Order::Train { building: home.id(), kind }, Ask::Other("cart"));
        }
    }
}
