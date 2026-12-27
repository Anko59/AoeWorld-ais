//! A range spends no food on its archers, a stable needs no gold for its
//! scouts. Keep both lines working and use long-range siege to open towns.
use super::{Ai, Ask, Turn, table, gap};
use aoe_sdk::{Age, Building, BuildingKind as B, Economy, Order, Tech as T, UnitKind as U, rules};

impl Ai {
    pub(super) fn lacks(&self, t: &Turn<'_>, tech: T) -> bool {
        t.world.civilisation().is_some_and(|c| !c.technologies().iter().any(|r| r.tech == tech))
    }

    pub(super) fn upgrade(&mut self, t: &mut Turn<'_>, e: &Economy, b: &[Building], army: usize, n: usize) {
        // Reserving resources only every few turns lets training
        // spend the upgrade budget between checks.
        if army > 140 && !self.due("smith", t.now, 3 * t.hz) { return; }
        let riders = self.war.riders;
        let bows = self.archers;
        let horsemen = army.saturating_sub(bows);
        let mut saved = false;
        let mut used = Vec::new();
        let wanted = [
            (T::Loom, true), (T::Crossbowman, bows >= 2), (T::Fletching, bows >= 3),
            (T::BodkinArrow, bows >= 5), (T::Pikeman, riders >= 3 || army>=34), (T::LightCavalry, horsemen >= 3),
            (T::Bracer, bows >= 12), (T::Arbalester, bows >= 12), (T::Bloodlines, horsemen >= 7),
            (T::ScaleBardingArmor, horsemen >= 9), (T::Husbandry, horsemen >= 11),
            (T::Forging, horsemen >= 12), (T::ThumbRing, bows >= 15), (T::Chemistry, army >= 40),
            (T::Hussar, horsemen >= 21), (T::ChainBardingArmor, horsemen >= 18),
            (T::Halberdier, riders >= 5 || army>=90), (T::PlateBardingArmor, horsemen >= 26),
            (T::IronCasting, horsemen >= 21), (T::BlastFurnace, horsemen >= 29),
            (T::Conscription, army >= 65), (T::PaddedArcherArmor, bows >= 22),
            (T::EliteSkirmisher, bows >= 25), (T::Caravan, self.road.carts >= 5),
            (T::LeatherArcherArmor, bows >= 30), (T::RingArcherArmor, bows >= 40),
            (T::Cavalier, n >= 140), (T::SiegeEngineers, n >= 160), (T::CappedRam, n >= 140),
            (T::Ballistics, n >= 145), (T::TownWatch, n >= 95), (T::Masonry, n >= 115),
            (T::Guilds, n >= 180), (T::SiegeRam, n >= 180), (T::MurderHoles, n >= 145),
            (T::GuardTower, n >= 150), (T::Hoardings, n >= 180), (T::Paladin, n >= 220),
            (T::HeavyCavalryArcher, n >= 230), (T::Squires, n >= 180),
        ];
        for (tech, want) in wanted {
            if !want || e.has_researched(tech) || self.bad_techs.contains_key(&(tech as u8)) { continue; }
            let rows = t.world.civilisation().map_or_else(|| table(), |c| c.technologies());
            let Some(r) = rows.iter().find(|r| r.tech == tech) else { continue; };
            if r.age > e.age() || t.world.civilisation().map_or_else(
                || r.prerequisite.is_some_and(|p| !e.has_researched(p)),
                |c| !c.meets_technology_prerequisite(r, &t.research)) { continue; }
            let sites = || b.iter().filter(|h| h.kind() == r.building && h.complete());
            if sites().any(|h| h.state.queued_technologies().any(|x| x == tech)) { continue; }
            let Some(h) = sites().filter(|h| h.state.production_queue.len() < 2 && !used.contains(&h.id()))
                .min_by_key(|h| h.state.production_queue.len()) else { continue; };
            let cost = t.tech_cost(tech);
            if t.pay(cost) {
                used.push(h.id());
                self.send(t, Order::Research { building: h.id(), tech }, Ask::Study(tech));
            } else if !saved && self.purse == 0 && self.war.alarm < army / 2 + 3
                && cost.food as u64 <= e.stockpile().food as u64 + e.state.recent_deliveries[0]
                && cost.gold as u64 <= e.stockpile().gold as u64 + e.state.recent_deliveries[2]
                && cost.wood as u64 <= e.stockpile().wood as u64 + e.state.recent_deliveries[1] {
                t.save(cost);
                saved = true;
            }
        }
    }

    pub(super) fn train(&mut self, t: &mut Turn<'_>, e: &Economy, b: &[Building], army: usize, n: usize, urgent: bool) {
        if e.free_population() == 0 || e.state.food_upkeep_shortage || t.sent >= 44 { return; }
        let castle = e.age() >= Age::Castle;
        let options = |site| t.world.civilisation().map_or_else(
            || rules::training_options(site, e.age(), &t.research),
            |c| c.training_options(site, e.age(), &t.research));
        let profile = |k| t.world.civilisation().and_then(|c| c.unit_profile(k)).unwrap_or_else(|| rules::unit_profile(k));
        let line = |list: &[U], kind: U| list.iter().copied().find(|k| profile(*k).line == kind);
        let stable = options(B::Stable);
        let range = options(B::ArcheryRange);
        let foot = options(B::Barracks);
        let siege = options(B::SiegeWorkshop);
        let spear = line(&foot, U::Spearman);
        let light = line(&stable, U::Scout).or_else(|| stable.iter().copied().find(|k| profile(*k).armed && t.unit_cost(*k).gold == 0));
        let heavy = line(&stable, U::Knight).or_else(|| stable.iter().copied().find(|k| profile(*k).armed && t.unit_cost(*k).gold > 0));
        let bow = line(&range, U::Archer).or_else(|| line(&range, U::CavalryArcher))
            .or_else(|| range.iter().copied().find(|k| profile(*k).armed && t.unit_cost(*k).gold > 0));
        let gun = line(&range, U::HandCannoneer);
        let skirm = line(&range, U::Skirmisher);
        let ram = line(&siege, U::BatteringRam);
        let cannon = line(&siege, U::BombardCannon);
        let treb = line(&options(B::Castle), U::Trebuchet);
        let mut pikes = 0;
        let mut engines = 0;
        let mut javelins = 0;
        let mut mounted = 0;
        let mut archers = 0;
        for &k in &self.men {
            if Some(k) == spear { pikes += 1; }
            else if Some(k) == light || Some(k) == heavy || k == U::Scout { mounted += 1; }
            else if Some(k) == bow || Some(k) == gun || Some(k) == skirm {
                archers += 1;
                javelins += usize::from(Some(k) == skirm);
            } else if matches!(k, U::Trebuchet | U::TrebuchetUnpacked | U::BombardCannon | U::BatteringRam | U::CappedRam | U::SiegeRam) { engines += 1; }
        }
        self.archers = archers;
        let desired_siege = if army >= 20 { (army / 32 + 1).min(24) } else { 0 };
        let wanted_pikes = if light.is_none() { army / 3 + 5 } else {
            (2*self.war.riders + army/10).min(army/3 + 5)
        };
        let target = if urgent { self.war.danger.first().copied() } else { self.war.goal }.or(self.road.forward).or(self.home);
        let mut free: Vec<_> = b.iter().filter(|h| h.idle() && matches!(h.kind(), B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop | B::Castle)).collect();
        free.sort_by_cached_key(|h| {
            let priority = match h.kind() {
                B::Castle => -800, B::SiegeWorkshop => -700,
                B::Barracks if self.war.riders > pikes => -200,
                B::ArcheryRange if archers < mounted || n < 55 => -130,
                B::Barracks => 150, _ => 0,
            };
            let speed = if h.kind() == B::Stable { 1.5 } else { 0.95 };
            let seconds = target.map_or(0, |p| {
                let district = self.road.towns.iter().copied()
                    .min_by_key(|q| aoe_sdk::distance_squared(*q,h.center())).unwrap_or(h.center());
                let detour = (self.routes.from(district, p) as f64 - gap(district, p)).max(0.);
                ((gap(h.center(), p) + detour) / speed) as i32
            });
            (priority + seconds, h.id())
        });
        let mut batches = std::collections::BTreeMap::<U, Vec<_>>::new();
        let mut slots = e.free_population() as usize;
        for h in free {
            if slots == 0 { break; }
            let affordable = |k: Option<U>| k.filter(|kind| t.has(t.unit_cost(*kind)));
            let pick = match h.kind() {
                B::Castle if engines < desired_siege => affordable(treb),
                B::SiegeWorkshop if engines < desired_siege => affordable(cannon).or_else(|| affordable(ram)),
                B::Stable => {
                    let knight = if t.bank.gold > 165 || (archers > army / 4 && t.bank.gold >= 75) || light.is_none() { affordable(heavy) } else { None };
                    knight.or_else(|| affordable(light))
                },
                B::ArcheryRange => {
                    let powder = if t.bank.food > 200 && self.war.riders < army / 4 { affordable(gun) } else { None };
                    powder.or_else(|| affordable(bow)).or_else(||
                        if (urgent && javelins < army/5+2 || castle && (javelins < army / 9 || t.bank.wood > 275)) && (t.bank.food > 60 || urgent) { affordable(skirm) } else { None })
                },
                B::Barracks if pikes < wanted_pikes || (castle && t.bank.wood > 260 && t.bank.food > 120)
                    || (urgent && army < 12) => affordable(spear).or_else(|| if !castle && urgent {
                        affordable(line(&foot, U::Militia))
                    } else { None }),
                _ => None,
            };
            // Protect the first ram's timber from the next archer.
            if h.kind()==B::SiegeWorkshop && pick.is_none() && engines == 0
                && army>=25 && !urgent && self.war.target.is_some() && self.purse==0
                && t.bank.gold>=50 && let Some(k)=ram.or(cannon) {
                t.save(t.unit_cost(k));
            }
            if let Some(k) = pick && t.pay(t.unit_cost(k)) {
                batches.entry(k).or_default().push(h.id());
                slots -= 1;
                if Some(k) == spear { pikes += 1; }
                if Some(k) == skirm { javelins += 1; }
                if matches!(h.kind(), B::SiegeWorkshop | B::Castle) { engines += 1; }
            }
        }
        for (kind, sites) in batches {
            for group in sites.chunks(5) {
                self.send(t, Order::TrainBatch { buildings: group.to_vec(), kind }, Ask::Other("levy"));
            }
        }
    }
}
