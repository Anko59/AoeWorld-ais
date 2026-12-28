//! Peace with whoever wants it: every seat is offered an alliance in the first seconds and again
//! now and then, and whoever takes it is a border that needs no guard. The friends are fought last,
//! one after another, when no other enemy is known. (The roll call is that of r3_108.)
use super::{Ai, Ask, Turn, trains};
use aoe_sdk::{
    AllianceOffer, DiplomacyMessage, DiplomaticStance, Order, PlayerId, TileCoord, World,
    distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const SEATS: u16 = 80;
const CALLS: u16 = 16;

#[derive(Default)]
pub struct Pact {
    /// Every other seat of the match, as far as it took an offer.
    seats: BTreeSet<PlayerId>,
    called: u16,
    wars: BTreeSet<PlayerId>,
    reply_at: BTreeMap<PlayerId, u64>,
    pub breach: u64,
    answered: BTreeSet<u64>,
    /// Where each friend lived when we made peace.
    homes: BTreeMap<PlayerId, TileCoord>,
    /// The last moment when a hostile building that trains was known.
    lull: u64,
    pub friends: usize,
}

impl Ai {
    pub fn verdict(&mut self, seat: PlayerId, fine: bool) {
        if fine {
            self.pact.seats.insert(seat);
        }
    }

    /// Whether a seat of the roll call was never seen by anybody of ours.
    pub fn has_strangers(&self) -> bool {
        self.pact.seats.iter().any(|s| !self.owners.contains(s))
    }

    fn offer(&mut self, turn: &mut Turn<'_>, player: PlayerId) {
        if self.pact.wars.contains(&player) { return; }
        let order = Order::Diplomacy { player, stance: DiplomaticStance::Ally };
        self.send(turn, order, Ask::Offer(player));
    }

    pub fn run_pact(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        let Some(me) = world.me() else { return };
        // We never request neutrality. When an ally declares war the server
        // changes our side to Neutral. Even our Castles will not return fire!
        if let Some(view) = world.diplomacy() {
            for seat in &view.seats {
                if seat.stance == DiplomaticStance::Neutral
                    && self.pact.reply_at.get(&seat.player).is_none_or(|t| *t <= now)
                {
                    let player = seat.player;
                    if self.pact.wars.insert(player) {
                        eprintln!("{}s pact broken by {:?}", world.seconds(), player);
                        self.pact.breach = now + 30 * hz;
                        self.timers.remove("map");
                    }
                    self.pact.reply_at.insert(player, now + 8 * hz);
                    let order = Order::Diplomacy { player, stance: DiplomaticStance::Enemy };
                    self.send(turn, order, Ask::Other("counterwar"));
                }
            }
        }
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
        if !self.due("envoys", now, 2 * hz) {
            return;
        }
        let hunted = self.war.victims();
        let mut allies: Vec<PlayerId> = Vec::new();
        if let Some(view) = world.diplomacy() {
            for market in &view.markets {
                if market.kind == aoe_sdk::BuildingKind::Market {
                    self.pact.homes.insert(market.player, market.tile);
                }
            }
            allies = view
                .seats
                .iter()
                .filter(|s| s.stance == DiplomaticStance::Ally && s.player != me)
                .map(|s| s.player)
                .collect();
            for seat in &view.seats {
                if seat.offer == AllianceOffer::Received && seat.stance != DiplomaticStance::Ally {
                    // No peace for him whom our army is about to finish.
                    let owner = self.owner_index(seat.player);
                    if !hunted.contains(&owner) {
                        eprintln!("{}s alliance with {:?}", world.seconds(), seat.player);
                        self.offer(turn, seat.player);
                    }
                }
            }
            for e in view.log.iter().rev().take(40) {
                if e.to != me || !e.message.replyable() || !self.pact.answered.insert(e.id) {
                    continue;
                }
                let friend = allies.contains(&e.from);
                let accepted = match e.message {
                    DiplomacyMessage::RequestStance(s) => {
                        let owner = self.owner_index(e.from);
                        s != DiplomaticStance::Enemy && !hunted.contains(&owner)
                    }
                    DiplomacyMessage::HoldOffensive => friend,
                    _ => false,
                };
                let message = DiplomacyMessage::Reply { request: e.id, accepted };
                let order = Order::DiplomacyMessage { player: e.from, message };
                self.send(turn, order, Ask::Other("reply"));
            }
        }
        self.pact.friends = allies.len();
        if self.due("offers", now, 240 * hz) {
            let ask: Vec<PlayerId> = self
                .pact
                .seats
                .iter()
                .filter(|s| !allies.contains(s))
                .filter(|s| {
                    let owner = self.owners.iter().position(|o| o == *s);
                    owner.is_none_or(|o| !hunted.contains(&(o as u64)))
                })
                .copied()
                .take(24)
                .collect();
            for seat in ask {
                self.offer(turn, seat);
            }
        }
        if self.known.values().any(|k| trains(k.kind)) {
            self.pact.lull = now;
            return;
        }
        // Nobody else is left, or nobody was found for five minutes: the nearest friend is next.
        let men = self.men.len();
        let quiet = now.saturating_sub(self.pact.lull);
        if !allies.is_empty()
            && men >= 80
            && world.seconds() > 3000
            && quiet > 300 * hz
            && self.due("stab", now, 240 * hz)
        {
            let home = self.home.unwrap_or(TileCoord::new(0, 0));
            let next = allies.iter().min_by_key(|a| {
                let at = self.pact.homes.get(*a);
                (at.map_or(i64::MAX, |t| distance_squared(*t, home)), **a)
            });
            if let Some(player) = next.copied() {
                self.pact.wars.insert(player);
                if let Some(&target) = self.pact.homes.get(&player) {
                    self.war.rally_to_market(target, now + 220 * hz);
                }
                eprintln!("{}s the pact with {player:?} ends, {men} men", world.seconds());
                let order = Order::Diplomacy { player, stance: DiplomaticStance::Enemy };
                self.send(turn, order, Ask::Other("break"));
            }
        }
    }

    /// A friend is no target: his town is forgotten, or his Town Center would count as fallen.
    pub fn spare_friends(&mut self, world: &World) {
        let Some(view) = world.diplomacy() else { return };
        for seat in view.seats.iter().filter(|s| s.stance == DiplomaticStance::Ally) {
            let owner = self.owner_index(seat.player);
            let house = self.known.values().find(|k| k.owner == owner).map(super::Known::center);
            if let Some(house) = house {
                self.pact.homes.insert(seat.player, house);
                self.known.retain(|_, k| k.owner != owner);
            }
            self.war.forgive(owner);
        }
    }
}
