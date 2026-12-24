//! Track individuals through fog, then turn the census into demand by unit kind.
use super::{Ai, Turn, gap, near};
use aoe_sdk::{BuildingKind as B, EntityId, TileCoord, Unit, UnitKind as U, World, rules};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub struct Contact {
    pub owner: u64,
    pub kind: U,
    pub tile: TileCoord,
    pub seen: u64,
    pub mounted: bool,
}

#[derive(Default)]
pub struct Intel {
    pub contacts: BTreeMap<EntityId, Contact>,
    pub demand: Vec<(U, f64)>,
    pub mounted: BTreeSet<U>,
    pub front_power: BTreeMap<u64, f64>,
    pub home_pressure: f64,
    pub ranged_pressure: f64,
    pub ranged_imports: BTreeMap<U, u8>,
}

impl Ai {
    pub fn observe_armies(&mut self, turn: &Turn<'_>, enemies: &[Unit]) {
        for enemy in enemies {
            if !fighter(enemy) {
                continue;
            }
            let owner = self.owner_index(enemy.owner());
            self.intel.contacts.insert(enemy.id(), Contact {
                owner, kind: enemy.kind(), tile: enemy.tile(), seen: turn.now,
                mounted: enemy.state.can_auto_scout,
            });
        }
        if enemies.iter().any(|unit| unit.kind().is_imported()) {
            for projectile in turn.world.projectiles() {
                if let Some(unit) = projectile.attacker.and_then(|id| turn.world.unit(id))
                    && !unit.mine && unit.kind().is_imported() && self.intel.contacts.contains_key(&unit.id())
                {
                    let distance = gap(projectile.from.tile_floor(), projectile.to.tile_floor());
                    if (2.0..=17.0).contains(&distance) {
                        let range = self.intel.ranged_imports.entry(unit.kind()).or_default();
                        *range = (*range).max(distance.ceil() as u8);
                    }
                }
            }
        }
        let horizon = 150 * turn.hz;
        self.intel.contacts.retain(|_, contact| turn.now.saturating_sub(contact.seen) < horizon);
        if !self.due("enemy census", turn.now, 2 * turn.hz) {
            return;
        }
        let Some(home) = self.home else { return };
        let mut totals: BTreeMap<U, f64> = BTreeMap::new();
        let mut observed = BTreeMap::new();
        let mut perimeter = vec![home];
        perimeter.extend(turn.world.my_complete_buildings(Some(B::TownCenter)).iter().map(|b| b.center()));
        let mut mounted = BTreeSet::new();
        let mut full = BTreeMap::new();
        let mut home_pressure = 0.0;
        let mut ranged_pressure = 0.0;
        for contact in self.intel.contacts.values() {
            if contact.kind.is_naval() {
                continue;
            }
            let seconds = (turn.now - contact.seen) / turn.hz;
            let freshness = (150 - seconds.min(150)) as f64 / 150.0;
            let defending = seconds < 22 && perimeter.iter().any(|at| near(*at, contact.tile, 30));
            let engaged = self.war.front_position.is_some_and(|at| near(at, contact.tile, 25));
            let weight = if defending { 2.8 } else if engaged { 1.45 } else if Some(contact.owner) == self.war.victim {
                1.0
            } else if near(home, contact.tile, 52) { 0.70 } else { 0.32 };
            if defending {
                home_pressure += freshness;
                if self.intel.enemy_profile(contact.kind, contact.mounted).range >= 3 {
                    ranged_pressure += freshness;
                }
            }
            *full.entry(contact.owner).or_default() += freshness;
            *totals.entry(contact.kind).or_default() += weight * freshness;
            if contact.mounted {
                mounted.insert(contact.kind);
            }
            if seconds < 80 && contact.kind != U::Scout {
                *observed.entry(contact.owner).or_insert(0_u32) += 1;
            }
        }
        // An unseen garrison is possible. Use small priors from completed trainers only
        // until a scout has actually seen that realm's army.
        let mut inferred = BTreeSet::new();
        for building in self.known.values() {
            let kind = match building.kind {
                B::Stable => U::Knight,
                B::ArcheryRange => U::Archer,
                B::Barracks => U::Militia,
                _ => continue,
            };
            if observed.get(&building.owner).copied().unwrap_or(0) < 6
                && inferred.insert((building.owner, kind))
            {
                *totals.entry(kind).or_default() += if near(home, building.center(), 52) { 1.25 } else { 0.45 };
            }
        }
        self.intel.demand = totals.into_iter().collect();
        self.intel.front_power = full;
        self.intel.home_pressure = home_pressure;
        self.intel.ranged_pressure = ranged_pressure;
        self.intel.mounted = mounted;
    }
}

impl Intel {
    pub fn enemy_profile(&self, kind: U, mobile: bool) -> Combatant {
        let mut unit = Combatant::enemy(kind, mobile);
        if let Some(range) = self.ranged_imports.get(&kind) {
            unit.range = unit.range.max(*range);
        }
        unit
    }
}

pub fn fighter(unit: &Unit) -> bool {
    unit.is_military() || unit.kind() == U::Scout
}

pub fn profile(world: &World, kind: U) -> rules::UnitProfile {
    world.civilisation().and_then(|c| c.unit_profile(kind))
        .unwrap_or_else(|| rules::unit_profile(kind))
}

pub fn ram(kind: U) -> bool {
    matches!(kind, U::BatteringRam | U::CappedRam | U::SiegeRam)
}

pub fn mounted(kind: U) -> bool {
    // The base table knows the classes of stock units. The public scout bit is
    // separately used where a foreign imported kind has no public combat row.
    !kind.is_imported() && rules::unit_counter_bonus(U::Spearman, kind) >= 10 && !kind.is_naval()
}

#[derive(Clone, Copy)]
pub struct Combatant {
    pub kind: U,
    pub line: U,
    pub range: u8,
    pub mounted: bool,
}

impl Combatant {
    pub fn own(world: &World, kind: U, mobile: bool) -> Self {
        let p = profile(world, kind);
        Self { kind, line: p.line, range: p.range, mounted: mobile || mounted(kind) }
    }

    pub fn enemy(kind: U, mobile: bool) -> Self {
        let p = rules::unit_profile(kind);
        Self { kind, line: p.line, range: p.range, mounted: mobile || mounted(kind) }
    }
}

/// Estimated exchange advantage relative to a neutral matchup. The class
/// damage is exact for public rows, while unit reach and armour are priors.
pub fn exchange(ours: Combatant, theirs: Combatant) -> f64 {
    let own_line = ours.line;
    let enemy_line = theirs.line;
    let our_range = ours.range;
    let their_range = theirs.range;
    let our_mount = ours.mounted;
    let their_mount = theirs.mounted;
    let mut inflicted = rules::unit_counter_bonus(ours.kind, theirs.kind);
    let mut received = rules::unit_counter_bonus(theirs.kind, ours.kind);
    // Imported pair modifiers are absent from this SDK table. Use the exposed
    // auto-scout capability as evidence for mobile melee, with a discounted
    // spear prior.
    if their_mount && theirs.kind.is_imported() && own_line == U::Spearman {
        inflicted = 9;
    }
    if our_mount && ours.kind.is_imported() && enemy_line == U::Spearman {
        received = 9;
    }
    if theirs.kind.is_imported() && !theirs.kind.is_naval() && their_range >= 3 && own_line == U::Skirmisher {
        inflicted = 2;
    }
    let factor = |bonus: u16| (1.0 + f64::from(bonus.min(40)) * 0.11).sqrt();
    let mut ratio = factor(inflicted) / factor(received);
    if enemy_line == U::Skirmisher && our_range >= 3 {
        ratio *= 0.72;
    }
    if own_line == U::Skirmisher && their_range >= 3 {
        ratio *= 1.36;
    }
    if ram(theirs.kind) {
        ratio *= if our_range >= 3 { 0.24 } else { 1.45 };
    }
    if ram(ours.kind) && !ram(theirs.kind) {
        ratio *= 0.23;
    }
    if own_line == U::Monk && their_mount && inflicted == 0 {
        ratio *= 1.28;
    }
    if our_mount && our_range <= 2 && their_range >= 3 && !their_mount {
        ratio *= 1.30;
    }
    if their_mount && their_range <= 2 && our_range >= 3 && !our_mount {
        ratio *= 0.77;
    }
    if our_range >= 3 && their_range <= 2 && !their_mount && !ram(theirs.kind) {
        ratio *= 1.24;
    }
    if their_range >= 3 && our_range <= 2 && !our_mount && !ram(ours.kind) {
        ratio *= 0.81;
    }
    if own_line == U::Mangonel && their_range >= 3 {
        ratio *= 1.48;
    }
    if enemy_line == U::Mangonel && our_range >= 3 {
        ratio *= 0.68;
    }
    ratio.clamp(0.13, 3.8)
}
