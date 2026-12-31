//! Peace with whoever wants it: a realm of many towns has long borders, and every friend is one
//! border less. Separate expeditions can also end a pact. (From Crown Road r3_246, after r3_138 and r3_108.)
use super::{Ai, NONE, Out, SEAT, View, trains};
use aoe_sdk::{
    AllianceOffer, DiplomacyMessage, DiplomaticStance, Order, PlayerId, TileCoord, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Pact {
    /// Every other seat of the match, as far as it took an offer.
    pub seats: BTreeSet<PlayerId>,
    called: usize,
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
        let mut hunted = self.war.victims();
        hunted.extend(self.column.declared.iter().copied());
        hunted.extend(self.watch.exposed.keys().copied());
        // Contacts are permanent. Make one overture when a contact opens.
        // Relatives and games without pacts can refuse it at the server.
        let met = v.w.met_realms();
        let end = met.len().min(self.pact.called+6);
        for &id in &met[self.pact.called.min(end)..end] {
            if id != me && !hunted.contains(&id)
                && v.w.diplomacy().is_some_and(|d| d.stance(id)==DiplomaticStance::Enemy) {
                self.offer(o,id);
                self.ban(SEAT,u64::from(id.0),now+10);
            }
        }
        self.pact.called=end;
        let mut allies: Vec<PlayerId> = Vec::new();
        if let Some(view) = v.w.diplomacy() {
            for seat in view.seats.iter().filter(|s| s.player != me) {
                match seat.stance {
                    DiplomaticStance::Ally => allies.push(seat.player),
                    // A friend has turned on us, and while we are neutral nobody strikes at him.
                    DiplomaticStance::Neutral if met.contains(&seat.player) => {
                        let order = Order::Diplomacy {
                            player: seat.player,
                            stance: DiplomaticStance::Enemy,
                        };
                        self.send(o, order, "treason", NONE, 0);
                    }
                    _ => {}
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
        if self.due("offers", now, 240) {
            let ask: Vec<PlayerId> = self
                .pact
                .seats
                .iter()
                .filter(|s| !allies.contains(s) && !hunted.contains(s) && !self.banned(SEAT,u64::from(s.0)))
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
        // Nobody else was found for four minutes: the nearest friend is next.
        if !allies.is_empty()
            && v.men.len() >= 100
            && now > 3450
            && now > self.pact.lull + 240
            && self.due("stab", now, 240)
        {
            let next = allies.iter().min_by_key(|a| {
                let at = self.pact.homes.get(*a);
                (at.map_or(i64::MAX, |t| distance_squared(*t, v.home)), **a)
            });
            if let Some(player) = next.copied() {
                self.column.declared.insert(player);
                eprintln!("{now}s the pact with {player:?} ends, {} men", v.men.len());
                let order = Order::Diplomacy { player, stance: DiplomaticStance::Enemy };
                self.send(o, order, "break", NONE, 0);
            }
        }
    }
}
