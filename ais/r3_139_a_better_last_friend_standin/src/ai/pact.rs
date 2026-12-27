//! Diplomacy. A roll call at the start offers every seat an alliance: whoever takes it is a safe
//! border, and the verdicts tell how many rivals there are, which the view of an AI never lists.
//! Allies are asked to strike our victim with us and are the last to be fought, one after another.
//! With everybody else we have one war at a time, and choose it by who is already busy: the quarrels
//! of others are read from whom their soldiers strike at.
use super::{Ai, Ask, Turn, trains};
use aoe_sdk::{
    AllianceOffer, DiplomacyMessage, DiplomaticStance, Order, PlayerId, ResourceKind, TileCoord,
    Unit, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

/// Seats asked in the roll call, and how many in one decision.
const SEATS: u16 = 80;
const CALLS: u16 = 16;

/// Two realms seen fighting each other.
#[derive(Clone, Copy)]
struct Quarrel {
    at: u64,
    blows: u32,
}

#[derive(Default)]
pub struct Pact {
    /// Every other seat of the match, as far as it took an offer.
    seats: BTreeSet<PlayerId>,
    gone: BTreeSet<PlayerId>,
    broken: BTreeSet<PlayerId>,
    called: u16,
    answered: BTreeSet<u64>,
    quarrels: BTreeMap<u64, Quarrel>,
    /// Who came to our gates last.
    pub raider: Option<(u64, u64)>,
    /// Whom an ally wants to see attacked.
    wish: Option<(u64, u64)>,
    /// Where each friend lived when we made peace.
    pub homes: BTreeMap<PlayerId, TileCoord>,
    /// The last moment when a hostile building that trains was known.
    lull: u64,
    pub friends: usize,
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
            gain += 40.0 + 2.0 * f64::from(q.blows.min(25));
        }
        if fresh(self.raider, 300) {
            gain += 60.0;
        }
        if fresh(self.wish, 300) {
            gain += 50.0;
        }
        gain
    }

    pub fn describe(&self) -> String {
        format!(
            "seats {} gone {} friends {} quarrels {:?} raider {:?}",
            self.seats.len(),
            self.gone.len(),
            self.friends,
            self.quarrels.iter().map(|(k, q)| (*k, q.blows)).collect::<Vec<_>>(),
            self.raider
        )
    }
}

impl Ai {
    /// The answer to an offer: a seat that never met us refuses only when it is out.
    pub fn verdict(&mut self, seat: PlayerId, fine: bool) {
        if fine {
            self.pact.seats.insert(seat);
            self.pact.gone.remove(&seat);
        } else if self.pact.seats.contains(&seat) && !self.owners.contains(&seat) {
            self.pact.gone.insert(seat);
        }
    }

    /// Living rivals nobody of ours has ever seen.
    pub fn unmet(&self) -> usize {
        self.pact
            .seats
            .iter()
            .filter(|s| !self.pact.gone.contains(s) && !self.owners.contains(s))
            .count()
    }

    fn offer(&mut self, turn: &mut Turn<'_>, player: PlayerId) {
        let order = Order::Diplomacy { player, stance: DiplomaticStance::Ally };
        self.send(turn, order, Ask::Offer(player));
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
                    self.offer(turn, PlayerId(id));
                }
            }
            return;
        }
        let hunted = self.war.victims();
        let mut allies: Vec<PlayerId> = Vec::new();
        if let Some(view) = world.diplomacy() {
            // After a broken alliance we can be neutral to an enemy who is
            // already attacking. Towers and auto-acquisition ignore neutrals.
            for seat in &view.seats {
                if seat.stance == DiplomaticStance::Neutral && seat.player != me {
                    self.pact.broken.insert(seat.player);
                    let order = Order::Diplomacy { player: seat.player, stance: DiplomaticStance::Enemy };
                    self.send(turn, order, Ask::Other("counterdeclare"));
                }
            }
            allies = view
                .seats
                .iter()
                .filter(|s| s.stance == DiplomaticStance::Ally && s.player != me)
                .map(|s| s.player)
                .collect();
            if self.due("envoys", now, 2 * hz) {
                for seat in &view.seats {
                    if !self.pact.broken.contains(&seat.player) && seat.offer == AllianceOffer::Received && seat.stance != DiplomaticStance::Ally
                    {
                        // No peace for him whom our army is about to finish.
                        let owner = self.owner_index(seat.player);
                        if !hunted.contains(&owner) {
                            eprintln!("{}s alliance with {:?}", world.seconds(), seat.player);
                            self.offer(turn, seat.player);
                        }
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
            }
        }
        self.pact.friends = allies.len();

        // Everybody is asked again now and then; whoever was never met and refuses is out.
        if self.due("offers", now, 240 * hz) {
            let ask: Vec<PlayerId> = self
                .pact
                .seats
                .iter()
                .filter(|s| !self.pact.gone.contains(s) && !self.pact.broken.contains(s) && !allies.contains(s))
                .filter(|s| {
                    let owner = self.owners.iter().position(|o| o == *s);
                    owner.is_none_or(|o| !hunted.contains(&(o as u64)))
                })
                .copied()
                .take(9)
                .collect();
            for seat in ask {
                self.offer(turn, seat);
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
        if self.due("tribute", now, 150 * hz)
            && let Some(view) = world.diplomacy()
        {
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
        // A broken alliance leaves them neutral, so their men do not strike first.
        let quiet = now.saturating_sub(self.pact.lull);
        let men = self.war.men();
        let last = !hostile && self.unmet() == 0 && men >= 40.0 && quiet > 20 * hz;
        let stale = !hostile && men >= 90.0 && quiet > 480 * hz;
        if (last || stale) && self.due("stab", now, 240 * hz) {
            let home = self.home.unwrap_or(TileCoord::new(0, 0));
            let next = allies.iter().min_by_key(|a| {
                let at = self.pact.homes.get(*a);
                (at.map_or(i64::MAX, |t| distance_squared(*t, home)), **a)
            });
            if let Some(player) = next.copied() {
                eprintln!("{}s the pact with {player:?} ends, {men:.0} men", world.seconds());
                self.pact.broken.insert(player);
                let order = Order::Diplomacy { player, stance: DiplomaticStance::Enemy };
                self.send(turn, order, Ask::Other("break"));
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
