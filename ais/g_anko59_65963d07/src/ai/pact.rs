//! Peace with whoever wants it: a realm of many towns has long borders, and every friend is one
//! border less. Friends are fought last. (From Crown Road r3_246, after r3_138 and r3_108.)
use super::{Ai, NONE, Out, SEAT, View, trains};
use aoe_sdk::{
    AllianceOffer, DiplomacyMessage, DiplomaticStance, Order, PlayerId, TileCoord, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const SEATS: u16 = 80;
const CALLS: u16 = 16;

#[derive(Default)]
pub struct Pact {
    /// Every other seat of the match, as far as it took an offer.
    pub seats: BTreeSet<PlayerId>,
    called: u16,
    /// Realms we have met and asked for peace.
    greeted: BTreeSet<PlayerId>,
    answered: BTreeSet<u64>,
    /// Where each friend lived when we made peace.
    homes: BTreeMap<PlayerId, TileCoord>,
    /// The last moment when a hostile building that trains was known.
    lull: u64,
    pub friends: usize,
}

impl Ai {
    fn offer(&mut self, o: &mut Out<'_>, player: PlayerId) {
        let order = Order::Diplomacy { player, stance: DiplomaticStance::Ally };
        self.send(o, order, "offer", SEAT, u64::from(player.0));
    }

    pub fn run_pact(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let now = v.now;
        let Some(me) = v.w.me() else { return };
        if self.pact.called < SEATS {
            let from = self.pact.called;
            self.pact.called += CALLS;
            for id in (from..from + CALLS).map(|id| PlayerId(id as _)) {
                if id != me {
                    self.offer(o, id);
                }
            }
            return;
        }
        let mut hunted = self.war.victims();
        hunted.extend(self.guests.betrayed.iter().map(|b| *b.0));
        let mut allies: Vec<PlayerId> = Vec::new();
        if let Some(view) = v.w.diplomacy() {
            for seat in view.seats.iter().filter(|s| s.player != me) {
                match seat.stance {
                    DiplomaticStance::Ally => allies.push(seat.player),
                    // A friend has turned on us, and while we are neutral nobody strikes at him.
                    DiplomaticStance::Neutral => {
                        let order = Order::Diplomacy {
                            player: seat.player,
                            stance: DiplomaticStance::Enemy,
                        };
                        self.send(o, order, "treason", NONE, 0);
                    }
                    DiplomaticStance::Enemy => {}
                }
            }
            for seat in &view.seats {
                if seat.offer == AllianceOffer::Received
                    && seat.stance == DiplomaticStance::Enemy
                    && !hunted.contains(&seat.player)
                    && !self.banned(SEAT, u64::from(seat.player.0))
                {
                    self.ban(SEAT, u64::from(seat.player.0), now + 20);
                    self.offer(o, seat.player);
                }
            }
            for e in view.log.iter().rev().take(40) {
                if e.to != me || !e.message.replyable() || !self.pact.answered.insert(e.id) {
                    continue;
                }
                let accepted = match e.message {
                    DiplomacyMessage::RequestStance(s) => {
                        s != DiplomaticStance::Enemy && !hunted.contains(&e.from)
                    }
                    DiplomacyMessage::HoldOffensive => allies.contains(&e.from),
                    _ => false,
                };
                let message = DiplomacyMessage::Reply { request: e.id, accepted };
                let order = Order::DiplomacyMessage { player: e.from, message };
                self.send(o, order, "reply", NONE, 0);
            }
        }
        self.pact.friends = allies.len();
        for ally in &allies {
            if let Some(house) =
                self.known.values().find(|k| k.owner == *ally).map(super::Known::at)
            {
                self.pact.homes.insert(*ally, house);
                self.known.retain(|_, k| k.owner != *ally);
            }
            self.war.forgive(*ally);
        }
        // Nobody can be asked before the first meeting, so the calls of the first seconds are lost.
        for player in v.w.met_realms().iter().copied() {
            if player != me
                && o.sent < 40
                && !allies.contains(&player)
                && !hunted.contains(&player)
                && !self.conquered.contains(&player)
                && self.pact.greeted.insert(player)
            {
                self.offer(o, player);
            }
        }
        if self.due("offers", now, 240) {
            let ask: Vec<PlayerId> = self
                .pact
                .seats
                .iter()
                .filter(|s| !allies.contains(s) && !hunted.contains(s))
                .copied()
                .take(24)
                .collect();
            for seat in ask {
                self.offer(o, seat);
            }
        }
        if self.known.values().any(|k| trains(k.kind)) {
            self.pact.lull = now;
            return;
        }
        // Nobody else was found for four minutes: the nearest friend is next. And a great army that
        // has nobody to visit does not stand about while two companies are on the road.
        let force = self.worth(&v.men);
        let great = v.men.len() >= self.guests.out() + 180
            && self.guests.lonely > 0
            && now > self.guests.lonely + 60
            && force * 0.5 > super::war::usual(now)
            && self.war.danger() * 5.0 < force;
        if !allies.is_empty()
            && v.men.len() >= 100
            && now > 3000
            && now > self.pact.lull + if great { 30 } else { 240 }
            && (great || !self.guests.busy())
            && self.outmatches(now, force * 0.8, None)
            && self.due("stab", now, if great { 120 } else { 240 })
        {
            let close = |a: &&PlayerId| self.pact.homes.get(*a).is_some_and(|t| super::near(*t, v.hold(*t), 130));
            let next = allies.iter().filter(close).min_by_key(|a| {
                let at = self.pact.homes.get(*a);
                (at.map_or(i64::MAX, |t| distance_squared(*t, v.home)), **a)
            });
            if let Some(player) = next.copied() {
                eprintln!("{now}s the pact with {player:?} ends, {} men", v.men.len());
                let order = Order::Diplomacy { player, stance: DiplomaticStance::Enemy };
                self.send(o, order, "break", NONE, 0);
            }
        }
    }
}
