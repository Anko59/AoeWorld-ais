//! Diplomacy (from r3_108 and r3_129). A roll call offers every seat an alliance: whoever takes it
//! is a safe border. With everybody else we are at war, and the tide goes first for whoever is busy
//! with another or has just broken at our gate. Friends are fought last, one by one.
use super::{Ai, Ask, Turn, trains};
use aoe_sdk::{
    AllianceOffer, DiplomacyMessage, DiplomaticStance, Order, PlayerId, ResourceKind, TileCoord,
    Unit, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

/// Seats asked in the roll call, and how many in one decision.
const SEATS: u16 = 80;
const CALLS: u16 = 10;

/// Two realms seen fighting each other.
#[derive(Clone, Copy)]
struct Quarrel {
    at: u64,
    blows: u32,
}

#[derive(Default)]
pub struct Pact {
    gone: BTreeSet<PlayerId>,
    called: u16,
    answered: BTreeSet<u64>,
    quarrels: BTreeMap<u64, Quarrel>,
    /// Who came to our gates last.
    pub raider: Option<(u64, u64)>,
    /// Whom an ally wants to see attacked.
    wish: Option<(u64, u64)>,
    /// The last moment when a hostile building that trains was known.
    lull: u64,
    pub friends: BTreeSet<PlayerId>,
}

impl Pact {
    /// How many tiles nearer a realm seems because its army is busy or broken.
    pub fn opening(&self, owner: u64, now: u64, hz: u64) -> f64 {
        let fresh = |x: Option<(u64, u64)>, wait: u64| {
            x.is_some_and(|(who, at)| who == owner && now < at + wait * hz)
        };
        let mut gain = 0.0;
        if let Some(q) = self.quarrels.get(&owner)
            && now < q.at + 240 * hz
        {
            gain += 30.0 + 2.0 * f64::from(q.blows.min(25));
        }
        if fresh(self.raider, 300) {
            gain += 50.0;
        }
        if fresh(self.wish, 300) {
            gain += 40.0;
        }
        gain
    }
}

impl Ai {
    /// The answer to an offer: a seat that never met us refuses only when it is out.
    pub fn verdict(&mut self, seat: PlayerId, fine: bool) {
        if fine {
            self.seats.insert(seat);
            self.pact.gone.remove(&seat);
        } else if self.seats.contains(&seat) && !self.owners.contains(&seat) {
            self.pact.gone.insert(seat);
        }
    }

    /// Living rivals nobody of ours has ever seen.
    pub fn unmet(&self) -> usize {
        self.seats
            .iter()
            .filter(|s| {
                !self.pact.gone.contains(s)
                    && !self.pact.friends.contains(s)
                    && !self.owners.contains(s)
            })
            .count()
    }

    fn stance(&mut self, turn: &mut Turn<'_>, player: PlayerId, stance: DiplomaticStance) {
        let ask = if stance == DiplomaticStance::Ally {
            Ask::Offer(player)
        } else {
            Ask::Other("stance")
        };
        self.send(turn, Order::Diplomacy { player, stance }, ask);
    }

    pub fn run_pact(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        let Some(me) = world.me() else { return };
        if self.pact.called < SEATS {
            let from = self.pact.called;
            self.pact.called += CALLS;
            for id in from..from + CALLS {
                if PlayerId(id) != me {
                    self.stance(turn, PlayerId(id), DiplomaticStance::Ally);
                }
            }
            return;
        }
        if !self.due("pact", now, 2 * hz) {
            return;
        }
        let hunted = self.war.victims();
        let Some(view) = world.diplomacy() else { return };
        let allies: Vec<PlayerId> = view
            .seats
            .iter()
            .filter(|s| s.stance == DiplomaticStance::Ally && s.player != me)
            .map(|s| s.player)
            .collect();
        for seat in &view.seats {
            if seat.player == me || seat.stance == DiplomaticStance::Ally {
                continue;
            }
            if seat.offer == AllianceOffer::Received {
                // No peace for him whom our army is about to finish.
                let owner = self.owner_index(seat.player);
                if !hunted.contains(&owner) {
                    eprintln!("{}s alliance with {:?}", world.seconds(), seat.player);
                    self.stance(turn, seat.player, DiplomaticStance::Ally);
                }
            } else if seat.stance == DiplomaticStance::Neutral && seat.offer != AllianceOffer::Sent
            {
                // A neutral invader is invisible to the towers and the guard.
                self.stance(turn, seat.player, DiplomaticStance::Enemy);
            }
        }
        let oldest = view.log.first().map_or(u64::MAX, |e| e.id);
        self.pact.answered.retain(|id| *id >= oldest);
        for e in view.log.iter().rev().take(60) {
            if e.to != me || !e.message.replyable() || !self.pact.answered.insert(e.id) {
                continue;
            }
            let friend = allies.contains(&e.from);
            let accepted = match e.message {
                DiplomacyMessage::RequestStance(s) => {
                    let owner = self.owner_index(e.from);
                    s != DiplomaticStance::Enemy && !hunted.contains(&owner)
                }
                DiplomacyMessage::AttackPlayer(target) if friend => {
                    let owner = self.owner_index(target);
                    self.pact.wish = Some((owner, now));
                    true
                }
                DiplomacyMessage::HoldOffensive => friend,
                _ => false,
            };
            let message = DiplomacyMessage::Reply { request: e.id, accepted };
            let order = Order::DiplomacyMessage { player: e.from, message };
            self.send(turn, order, Ask::Other("reply"));
        }
        self.pact.friends = allies.iter().copied().collect();
        // What was remembered of a friend is no target.
        let friendly: Vec<u64> = allies.iter().map(|a| self.owner_index(*a)).collect();
        self.known.retain(|_, k| !friendly.contains(&k.owner));

        // Everybody is asked again now and then; whoever was never met and refuses is out.
        if self.due("offers", now, 240 * hz) {
            let ask: Vec<PlayerId> = self
                .seats
                .iter()
                .filter(|s| !self.pact.gone.contains(s) && !allies.contains(s))
                .filter(|s| {
                    let owner = self.owners.iter().position(|o| o == *s);
                    owner.is_none_or(|o| !hunted.contains(&(o as u64)))
                })
                .copied()
                .take(30)
                .collect();
            for seat in ask {
                self.stance(turn, seat, DiplomaticStance::Ally);
            }
        }

        let hostile = self.known.values().any(|k| trains(k.kind));
        if hostile {
            self.pact.lull = now;
        }
        if allies.is_empty() {
            return;
        }
        // Together against the one we fight.
        if let Some(target) = hunted.first().and_then(|v| self.owners.get(*v as usize)).copied()
            && self.due("together", now, 100 * hz)
        {
            for ally in allies.iter().take(5) {
                let message = DiplomacyMessage::AttackPlayer(target);
                let order = Order::DiplomacyMessage { player: *ally, message };
                self.send(turn, order, Ask::Other("together"));
            }
        }
        if self.due("tribute", now, 150 * hz) {
            let s = turn.bank;
            let lacking = [
                (s.wood, ResourceKind::Wood),
                (s.gold, ResourceKind::Gold),
                (s.food, ResourceKind::Food),
            ];
            let least = lacking.into_iter().min_by_key(|(have, _)| *have);
            if let Some((have, resource)) = least
                && have < 150
                && let Some(market) = view.markets.first()
            {
                let message = DiplomacyMessage::RequestTribute { resource, amount: 200 };
                let order = Order::DiplomacyMessage { player: market.player, message };
                self.send(turn, order, Ask::Other("tribute"));
            }
        }
        // The last one standing: when nobody else is left, the friends' turn comes, one by one.
        let quiet = now.saturating_sub(self.pact.lull);
        let men = self.men.len();
        let last = !hostile && self.unmet() == 0 && men >= 50 && quiet > 20 * hz;
        let stale = !hostile && men >= 100 && quiet > 480 * hz;
        if (last || stale) && self.due("stab", now, 240 * hz) {
            let home = self.home.unwrap_or(TileCoord::new(0, 0));
            let next = view
                .markets
                .iter()
                .min_by_key(|m| (distance_squared(m.tile, home), m.player))
                .map(|m| m.player)
                .or_else(|| allies.first().copied());
            if let Some(player) = next {
                eprintln!("{}s the pact with {player:?} ends, {men} men", world.seconds());
                self.stance(turn, player, DiplomaticStance::Enemy);
            }
        }
    }

    /// Whom do the soldiers of others strike at? Two rivals at each other's throats are both easy.
    pub fn eavesdrop(&mut self, turn: &Turn<'_>, enemies: &[Unit]) {
        let (now, hz) = (turn.now, turn.hz);
        if !self.due("eavesdrop", now, 2 * hz) {
            return;
        }
        let world = turn.world;
        let me = world.me();
        for e in enemies.iter().filter(|e| e.is_military()).take(60) {
            let Some(id) = e.state.attack_target else { continue };
            let other = world
                .unit(id)
                .map(|u| u.owner())
                .or_else(|| world.building(id).map(|b| b.owner()));
            let Some(other) = other else { continue };
            if Some(other) == me || other == e.owner() {
                // Whoever strikes us is the raider whose home is open.
                if Some(other) == me {
                    let owner = self.owner_index(e.owner());
                    self.pact.raider = Some((owner, now));
                }
                continue;
            }
            for player in [e.owner(), other] {
                let owner = self.owner_index(player);
                let q = self.pact.quarrels.entry(owner).or_insert(Quarrel { at: now, blows: 0 });
                if now > q.at + 240 * hz {
                    q.blows = 0;
                }
                q.at = now;
                q.blows += 1;
            }
        }
    }
}
