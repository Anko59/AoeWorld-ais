//! Peace with whoever wants it. The parent called every seat its enemy only to count them; the same
//! roll call offers an alliance instead, and whoever takes it is a border that needs no guard. A
//! friend who declares war leaves us Neutral, and then neither Castles nor soldiers answer him: we
//! say Enemy at once. The friends are fought last, one after another. (After r3_108 and r3_137.)
use super::{Ai, Ask, Turn, trains};
use aoe_sdk::{
    AllianceOffer, BuildingKind, DiplomacyMessage, DiplomaticStance, Order, PlayerId, TileCoord,
    Unit, World, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const SEATS: u16 = 80;
const CALLS: u16 = 10;

#[derive(Default)]
pub struct Pact {
    called: u16,
    /// Who is an enemy for good.
    wars: BTreeSet<PlayerId>,
    reply_at: BTreeMap<PlayerId, u64>,
    answered: BTreeSet<u64>,
    /// Where each friend lived when we made peace.
    homes: BTreeMap<PlayerId, TileCoord>,
    /// The last moment when a hostile building that trains was known.
    lull: u64,
    pub friends: usize,
}

/// Everybody who may strike us. Who broke a pact is Neutral for a moment, and `visible_enemies`
/// does not know him.
pub fn foes(world: &World) -> Vec<Unit> {
    let mut all = world.visible_enemies();
    if world
        .diplomacy()
        .is_some_and(|d| d.seats.iter().any(|s| s.stance == DiplomaticStance::Neutral))
    {
        all.extend(world.visible_neutrals());
    }
    all
}

impl Ai {
    fn offer(&mut self, turn: &mut Turn<'_>, player: PlayerId) {
        if !self.pact.wars.contains(&player) {
            let order = Order::Diplomacy { player, stance: DiplomaticStance::Ally };
            self.send(turn, order, Ask::Other("offer"));
        }
    }

    pub fn run_pact(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        let Some(me) = world.me() else { return };
        if let Some(view) = world.diplomacy() {
            for seat in view.seats.iter().filter(|s| s.stance == DiplomaticStance::Neutral) {
                let player = seat.player;
                if self.pact.reply_at.get(&player).is_some_and(|t| *t > now) {
                    continue;
                }
                if self.pact.wars.insert(player) {
                    eprintln!("{}s pact broken by {player:?}", world.seconds());
                }
                self.pact.reply_at.insert(player, now + 8 * hz);
                let order = Order::Diplomacy { player, stance: DiplomaticStance::Enemy };
                self.send(turn, order, Ask::Other("counterwar"));
            }
        }
        if world.seconds() < 6 {
            return;
        }
        if self.pact.called < SEATS {
            let from = self.pact.called;
            self.pact.called += CALLS;
            // Enemy is what they all are already: the verdict tells whether the seat exists, also
            // for those whom the engine lets nobody ally with.
            for player in (from..from + CALLS).map(PlayerId).filter(|p| *p != me) {
                let order = Order::Diplomacy { player, stance: DiplomaticStance::Enemy };
                self.send(turn, order, Ask::Seat(player));
            }
            return;
        }
        if !self.due("envoys", now, 2 * hz) {
            return;
        }
        let hunted = self.war.victims();
        let mut allies: Vec<PlayerId> = Vec::new();
        if let Some(view) = world.diplomacy() {
            for market in view.markets.iter().filter(|m| m.kind == BuildingKind::Market) {
                self.pact.homes.insert(market.player, market.tile);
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
                        self.offer(turn, seat.player);
                    }
                }
            }
            for e in view.log.iter().rev().take(40) {
                if e.to != me || !e.message.replyable() || !self.pact.answered.insert(e.id) {
                    continue;
                }
                let accepted = match e.message {
                    DiplomacyMessage::RequestStance(s) => {
                        let owner = self.owner_index(e.from);
                        s != DiplomaticStance::Enemy && !hunted.contains(&owner)
                    }
                    DiplomacyMessage::HoldOffensive => allies.contains(&e.from),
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
        if !allies.is_empty()
            && men >= 80
            && world.seconds() > 3000
            && now.saturating_sub(self.pact.lull) > 300 * hz
            && self.due("stab", now, 240 * hz)
        {
            let home = self.home.unwrap_or(TileCoord::new(0, 0));
            let next = allies.iter().min_by_key(|a| {
                let at = self.pact.homes.get(*a);
                (at.map_or(i64::MAX, |t| distance_squared(*t, home)), **a)
            });
            if let Some(player) = next.copied() {
                self.pact.wars.insert(player);
                if let Some(at) = self.pact.homes.get(&player) {
                    self.war.trail = Some((*at, now + 60 * hz));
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
