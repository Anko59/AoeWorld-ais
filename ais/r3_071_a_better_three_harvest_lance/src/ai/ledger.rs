//! The war ledger: how strong each rival was when we last looked, and what each campaign has cost
//! and won. Nobody marches on a guess, and nobody is fed into a fight that is being lost.
use super::{Ai, Turn, near};
use aoe_sdk::{BuildingKind as B, Event, TileCoord, UnitKind};
use std::collections::{BTreeMap, VecDeque};

/// One death: when, which host was concerned, our loss and theirs.
struct Entry {
    at: u64,
    host: usize,
    lost: f64,
    won: f64,
}

#[derive(Default)]
pub struct Ledger {
    /// The most soldiers of a rival we knew of at one time, and when.
    peak: BTreeMap<u64, (f64, u64)>,
    /// When we last saw a Town Center or a school of his with our own eyes.
    looked: BTreeMap<u64, u64>,
    toll: VecDeque<Entry>,
    /// Losses of rivals, whoever caused them: when, whose, how much.
    wounds: VecDeque<(u64, u64, f64)>,
}

impl Ledger {
    /// Rivals who bled lately are open to us.
    pub fn opening(&self, owner: u64, now: u64, hz: u64) -> f64 {
        let span = (180 * hz) as f64;
        self.wounds
            .iter()
            .filter(|(_, o, _)| *o == owner)
            .map(|(at, _, w)| w * (1.0 - (now.saturating_sub(*at)) as f64 / span).max(0.0))
            .sum()
    }

    /// What a host lost and what it killed in the last `span` ticks.
    pub fn exchange(&self, host: usize, now: u64, span: u64) -> (f64, f64) {
        self.toll
            .iter()
            .filter(|e| e.host == host && e.at + span >= now)
            .fold((0.0, 0.0), |(l, w), e| (l + e.lost, w + e.won))
    }

    /// The host is gone; the next one with this number starts a new page.
    pub fn forget(&mut self, host: usize) {
        self.toll.retain(|e| e.host != host);
    }

    pub fn fresh_look(&self, owner: u64, now: u64, hz: u64) -> bool {
        self.looked.get(&owner).is_some_and(|at| now < at + 150 * hz)
    }

    pub fn last_look(&self, owner: u64) -> u64 {
        self.looked.get(&owner).copied().unwrap_or(0)
    }
}

impl Ai {
    /// Books this decision's events. Call it before the war prunes its dead.
    pub(super) fn book(&mut self, turn: &Turn<'_>, events: &[Event]) {
        let (now, hz) = (turn.now, turn.hz);
        for event in events {
            match *event {
                Event::UnitDied { id, kind, mine: true, .. } if kind != UnitKind::Villager => {
                    let worth = self.profile(kind).worth;
                    if let Some(host) = self.war.host_of(id) {
                        self.ledger.toll.push_back(Entry { at: now, host, lost: worth, won: 0.0 });
                    }
                }
                Event::UnitDied { kind, owner, mine: false, tile, .. } => {
                    let owner = self.owner_index(owner);
                    let worth = if kind == UnitKind::Villager { 1.0 } else { self.profile(kind).worth };
                    if kind != UnitKind::Villager && let Some(peak) = self.ledger.peak.get_mut(&owner) {
                        peak.0 = (peak.0 - worth).max(0.0);
                    }
                    if let Some(host) = self.war.host_near(tile, 30) {
                        // With a third realm on the field most of these kills are not ours.
                        let shared = self.war.strangers(tile, 24, owner, now, 12 * hz) > 8.0;
                        let won = if shared { worth * 0.35 } else { worth };
                        self.ledger.toll.push_back(Entry { at: now, host, lost: 0.0, won });
                    }
                    // Who broke at our own gate cannot hold his own.
                    let gate = self.home.is_some_and(|h| near(h, tile, 44));
                    self.ledger.wounds.push_back((now, owner, worth * if gate { 1.5 } else { 1.0 }));
                }
                Event::BuildingDestroyed { id, mine: false, kind, owner } => {
                    let owner = self.owner_index(owner);
                    let weight = match kind {
                        B::TownCenter => {
                            if let Some(k) = self.known.get(&id) {
                                self.fallen_towns.push((k.center(), now));
                            }
                            22.0
                        }
                        B::Castle | B::Barracks | B::Stable | B::ArcheryRange => 6.0,
                        _ => continue,
                    };
                    self.ledger.wounds.push_back((now, owner, weight));
                }
                _ => {}
            }
        }
        while self.ledger.toll.front().is_some_and(|e| e.at + 240 * hz < now) {
            self.ledger.toll.pop_front();
        }
        while self.ledger.wounds.front().is_some_and(|w| w.0 + 180 * hz < now) {
            self.ledger.wounds.pop_front();
        }
        if !self.due("ledger", now, hz) {
            return;
        }
        for b in turn.world.known_enemy_buildings() {
            if b.visible && matches!(b.kind(), B::TownCenter | B::Castle | B::Stable | B::ArcheryRange | B::Barracks) {
                let owner = self.owner_index(b.owner());
                self.ledger.looked.insert(owner, now);
            }
        }
        for (owner, seen) in self.war.strengths() {
            let old = self.reckoned(owner, now, hz);
            if seen >= old {
                self.ledger.peak.insert(owner, (seen, now));
            }
        }
    }

    /// The strongest he was seen, fading slowly: an army out of sight is not gone.
    fn reckoned(&self, owner: u64, now: u64, hz: u64) -> f64 {
        self.ledger.peak.get(&owner).map_or(0.0, |(worth, at)| {
            let minutes = (now.saturating_sub(*at)) as f64 / (60 * hz) as f64;
            worth * (1.0 - 0.04 * minutes).max(0.3)
        })
    }

    pub(super) fn rival_strength(&self, turn: &Turn<'_>, owner: u64) -> f64 {
        self.reckoned(owner, turn.now, turn.hz)
    }

    /// How strong a host must be to march on this rival. Without a recent look at his town he
    /// counts as strong as the usual realm of that minute.
    pub(super) fn price_of_war(&self, turn: &Turn<'_>, owner: u64) -> f64 {
        let minute = turn.world.seconds() as f64 / 60.0;
        let forts: f64 = self
            .known
            .values()
            .filter(|k| k.owner == owner && k.kind == B::Castle)
            .count()
            .min(3) as f64
            * 12.0;
        // Whoever else besieges him will turn on us.
        let guests = self
            .known
            .values()
            .filter(|k| k.owner == owner && k.kind == B::TownCenter)
            .map(|k| self.war.strangers(k.center(), 32, owner, turn.now, 90 * turn.hz))
            .fold(0.0, f64::max);
        let measured = self.rival_strength(turn, owner) * 1.4 + guests * 0.8 + forts;
        let usual = 40.0 + 6.0 * (minute - 40.0).clamp(0.0, 45.0);
        let open = self.ledger.opening(owner, turn.now, turn.hz) > 9.0;
        let guess = if self.ledger.fresh_look(owner, turn.now, turn.hz) {
            38.0 + (minute - 40.0).clamp(0.0, 40.0)
        } else if open {
            usual * 0.7
        } else {
            usual
        };
        measured.max(guess)
    }

    /// The rival we know least about among those near enough to fight us.
    pub(super) fn whom_to_watch(&self, home: TileCoord) -> Option<TileCoord> {
        let mut towns: BTreeMap<u64, (f64, TileCoord)> = BTreeMap::new();
        for k in self.known.values().filter(|k| k.kind == B::TownCenter) {
            let far = super::gap(k.center(), home);
            let entry = towns.entry(k.owner).or_insert((far, k.center()));
            if far < entry.0 {
                *entry = (far, k.center());
            }
        }
        let mut near_ones: Vec<_> = towns.into_iter().map(|(o, (far, at))| (far as i64, o, at)).collect();
        near_ones.sort_unstable();
        near_ones
            .into_iter()
            .take(4)
            .min_by_key(|(far, owner, _)| (self.ledger.last_look(*owner), *far))
            .map(|(_, _, at)| at)
    }

    /// Soldiers the towns owe themselves by the clock before they pay for more growth.
    pub(super) fn guard_owed(&self, seconds: u64, count: usize) -> usize {
        let m = (seconds / 60) as usize;
        let clock = match m {
            0..=15 => 3,
            16..=30 => 3 + (m - 15) * 13 / 15,
            31..=40 => 16 + (m - 30) * 14 / 10,
            41..=50 => 30 + (m - 40) * 2,
            _ => 50 + (m - 50) * 5,
        };
        clock.min(count * 55 / 100)
    }
}
