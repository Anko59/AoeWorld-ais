//! Friends: every seat is offered an alliance, whoever takes it is a safe border, and the friends
//! are fought last. A seat that stands Neutral towards us is an invader no tower shoots at, so it
//! hears Enemy at once. (Facts from r3_108 and r3_137; the code is written anew.)
use super::{Ai, NONE, Out, SEAT, View, trains};
use aoe_sdk::{
    AllianceOffer, DiplomacyMessage, DiplomaticStance as Stance, Order, PlayerId,
};
use std::collections::BTreeSet;

const SEATS: u16 = 80;
const CALLS: u16 = 16;

#[derive(Default)]
pub struct Pact {
    called: u16,
    /// Seats that exist, and those that are out of the game.
    seats: BTreeSet<PlayerId>,
    gone: BTreeSet<PlayerId>,
    pub friends: BTreeSet<PlayerId>,
    answered: BTreeSet<u64>,
    /// When a hostile building that trains was last known.
    lull: u64,
}

impl Pact {
    pub fn describe(&self) -> String {
        format!("seats {} gone {} friends {}", self.seats.len(), self.gone.len(), self.friends.len())
    }
}

impl Ai {
    /// The answer to an offer: a seat that nobody of ours ever met refuses only when it is out.
    pub fn verdict(&mut self, seat: PlayerId, fine: bool) {
        if fine {
            self.pact.seats.insert(seat);
            self.pact.gone.remove(&seat);
        } else if self.pact.seats.contains(&seat) && !self.war.met.contains(&seat) {
            self.pact.gone.insert(seat);
        }
    }

    /// Living rivals nobody of ours has ever seen.
    pub fn unmet(&self) -> usize {
        self.pact
            .seats
            .iter()
            .filter(|s| {
                !self.pact.gone.contains(s)
                    && !self.pact.friends.contains(s)
                    && !self.war.met.contains(s)
            })
            .count()
    }

    fn stance(&mut self, o: &mut Out<'_>, player: PlayerId, stance: Stance) {
        let what = if stance == Stance::Ally { SEAT } else { NONE };
        self.send(o, Order::Diplomacy { player, stance }, "stance", what, u64::from(player.0));
    }

    pub fn run_pact(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let Some(me) = v.w.me() else { return };
        if self.pact.called < SEATS {
            let from = self.pact.called;
            self.pact.called += CALLS;
            for id in (from..from + CALLS).filter(|id| PlayerId(*id) != me) {
                self.stance(o, PlayerId(id), Stance::Ally);
            }
            return;
        }
        if !self.due("pact", v.now, 2) {
            return;
        }
        let hunted = self.war.victims();
        let Some(view) = v.w.diplomacy() else { return };
        let friends: BTreeSet<PlayerId> = view
            .seats
            .iter()
            .filter(|s| s.stance == Stance::Ally && s.player != me)
            .map(|s| s.player)
            .collect();
        for seat in &view.seats {
            if seat.player == me || seat.stance == Stance::Ally {
                continue;
            }
            if seat.offer == AllianceOffer::Received {
                // No peace for him whom our army is about to finish.
                if !hunted.contains(&seat.player) {
                    eprintln!("{}s alliance with {:?}", v.now, seat.player);
                    self.stance(o, seat.player, Stance::Ally);
                }
            } else if seat.stance == Stance::Neutral && seat.offer != AllianceOffer::Sent {
                self.stance(o, seat.player, Stance::Enemy);
            }
        }
        let oldest = view.log.first().map_or(u64::MAX, |e| e.id);
        self.pact.answered.retain(|id| *id >= oldest);
        for e in view.log.iter().rev().take(40) {
            if e.to != me || !e.message.replyable() || !self.pact.answered.insert(e.id) {
                continue;
            }
            let accepted = match e.message {
                DiplomacyMessage::RequestStance(s) => {
                    s != Stance::Enemy && !hunted.contains(&e.from)
                }
                DiplomacyMessage::AttackPlayer(_) | DiplomacyMessage::HoldOffensive => {
                    friends.contains(&e.from)
                }
                _ => false,
            };
            let message = DiplomacyMessage::Reply { request: e.id, accepted };
            let order = Order::DiplomacyMessage { player: e.from, message };
            self.send(o, order, "reply", NONE, 0);
        }
        // What was remembered of a friend is no target.
        self.known.retain(|_, k| !friends.contains(&k.owner));
        self.war.spare(&friends);
        self.pact.friends = friends;

        if self.due("offers", v.now, 240) {
            let ask: Vec<PlayerId> = self
                .pact
                .seats
                .iter()
                .filter(|s| {
                    !self.pact.gone.contains(s)
                        && !self.pact.friends.contains(s)
                        && !hunted.contains(s)
                })
                .copied()
                .take(30)
                .collect();
            for seat in ask {
                self.stance(o, seat, Stance::Ally);
            }
        }
        let hostile = self.known.values().any(|k| trains(k.kind));
        if hostile || self.pact.lull == 0 {
            self.pact.lull = v.now;
        }
        if self.pact.friends.is_empty() {
            return;
        }
        // Together against the one we fight.
        if let Some(target) = hunted.first().copied()
            && self.due("together", v.now, 100)
        {
            for ally in self.pact.friends.iter().copied().take(5).collect::<Vec<_>>() {
                let message = DiplomacyMessage::AttackPlayer(target);
                self.send(o, Order::DiplomacyMessage { player: ally, message }, "ask", NONE, 0);
            }
        }
        // When nobody else is left the friends' turn comes, the nearest first, one by one.
        let quiet = v.now.saturating_sub(self.pact.lull);
        let men = v.men.len();
        let last = self.unmet() == 0 && men >= 60 && quiet > 25;
        if !hostile && (last || (men >= 120 && quiet > 480)) && self.due("stab", v.now, 240) {
            let next = view
                .markets
                .iter()
                .filter(|m| self.pact.friends.contains(&m.player))
                .min_by_key(|m| (aoe_sdk::distance_squared(m.tile, v.home), m.player))
                .map(|m| m.player)
                .or_else(|| self.pact.friends.first().copied());
            if let Some(player) = next {
                eprintln!("{}s the pact with {player:?} ends, {men} men", v.now);
                self.stance(o, player, Stance::Enemy);
            }
        }
    }
}
