//! Peace with whoever wants it: a realm of many towns has long borders, and every friend is one
//! border less. Friends are fought last. (After r3_138, which has it from r3_108.)
use super::{Ai, NONE, OFFER, Out, SEAT, View, trains};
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
    answered: BTreeSet<u64>,
    /// Where each friend lived when we made peace.
    pub homes: BTreeMap<PlayerId, TileCoord>,
    pub former: Option<(PlayerId,TileCoord,u64)>,
    /// The last moment when a hostile building that trains was known.
    lull: u64,
    pub friends: usize,
}

impl Ai {
    fn offer(&mut self, o: &mut Out<'_>, player: PlayerId) {
        let order = Order::Diplomacy { player, stance: DiplomaticStance::Ally };
        self.send(o, order, "offer", OFFER, u64::from(player.0));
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
        let hunted = self.war.victims();
        let mut allies: Vec<PlayerId> = Vec::new();
        if self.pact.former.is_some_and(|(p,_,until)| self.conquered.contains(&p)
                || now>=until || self.known.values().any(|k|k.owner==p && trains(k.kind))) {
            self.pact.former=None;
        }
        if let Some(view) = v.w.diplomacy() {
            for market in &view.markets {
                if market.kind==aoe_sdk::BuildingKind::Market && !self.conquered.contains(&market.player) {
                    self.pact.homes.entry(market.player).or_insert(market.tile);
                }
            }
            for seat in view.seats.iter().filter(|s| s.player != me) {
                if self.conquered.contains(&seat.player) {continue;}
                match seat.stance {
                    DiplomaticStance::Ally => allies.push(seat.player),
                    // We never ask for this: a friend has turned on us, and while we are neutral
                    // neither towers nor men strike at him.
                    DiplomaticStance::Neutral => {
                        let order = Order::Diplomacy {
                            player: seat.player,
                            stance: DiplomaticStance::Enemy,
                        };
                        self.send(o, order, "treason", SEAT, u64::from(seat.player.0));
                        if let Some(at)=self.pact.homes.get(&seat.player) {
                            self.pact.former=Some((seat.player,*at,now+240));
                        }
                    }
                    DiplomaticStance::Enemy => {}
                }
            }
            for seat in &view.seats {
                if seat.offer == AllianceOffer::Received
                    && seat.stance == DiplomaticStance::Enemy
                    && !hunted.contains(&seat.player)
                    && !self.pact.former.is_some_and(|(p,_,_)|p==seat.player)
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
        // A friend is no target, and his Town Center has not fallen.
        for ally in &allies {
            if let Some(house) = self.known.values().find(|k| k.owner == *ally).map(super::Known::at)
            {
                self.pact.homes.insert(*ally, house);
                self.known.retain(|_, k| k.owner != *ally);
            }
            self.war.forgive(*ally);
        }
        // Confirm that the realms we are marching against can still
        // be addressed, even when our scouts left their towns long ago.
        if now>1600 && self.due("campaigns",now,36) {
            for &player in &hunted {
                if allies.contains(&player) || self.conquered.contains(&player) {continue;}
                let order=Order::Diplomacy{player,stance:DiplomaticStance::Enemy};
                self.send(o,order,"enemy",SEAT,u64::from(player.0));
            }
        }
        if self.due("offers", now, 240) {
            let ask: Vec<PlayerId> = self
                .pact
                .seats
                .iter()
                .filter(|s| !allies.contains(s) && !hunted.contains(s)
                    && !self.pact.former.is_some_and(|(p,_,_)| p==**s))
                .copied()
                .take(24)
                .collect();
            for seat in ask {
                self.offer(o, seat);
            }
        }
        if self.pact.former.is_some() || self.known.values().any(|k| trains(k.kind) && k.kind!=aoe_sdk::BuildingKind::Dock) {
            self.pact.lull = now;
            return;
        }
        // After a quiet interval, the nearest friend is next.
        if !allies.is_empty()
            && v.men.len() >= 100
            && now > 3000
            && now > self.pact.lull + if v.men.len()>=300 {55} else {200}
            && self.due("stab", now, 240)
        {
            let next = allies.iter().min_by_key(|a| {
                let at = self.pact.homes.get(*a);
                (at.map_or(i64::MAX, |t| distance_squared(*t, v.home)), **a)
            });
            if let Some(player) = next.copied() {
                eprintln!("{now}s the pact with {player:?} ends, {} men", v.men.len());
                let order = Order::Diplomacy { player, stance: DiplomaticStance::Enemy };
                self.send(o, order, "break", SEAT, u64::from(player.0));
                if let Some(at)=self.pact.homes.get(&player) {
                    self.pact.former=Some((player,*at,now+300));
                }
            }
        }
    }
}
