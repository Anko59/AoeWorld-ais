//! The town: one list, paid from the top. Whatever cannot be paid yet puts its price aside, so the
//! order of the list is the whole plan: safety, the court, the next age, the next Town Center,
//! steel, engines, the army that is owed, Villagers, camps, fields, schools, and swords from
//! everything that is left.
use super::{Ai, KIND, NONE, Out, TECH, View, near, toward};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Order, RallyTarget, ResourceKind as R,
    Stockpile, Tech, TileCoord, TradeResource, UnitKind as U, WorldPosition,
    distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// The most Villagers and soldiers the plan asks for: far beyond what an hour can feed.
const PEOPLE: usize = 800;
const ARMY: usize = 1000;

#[derive(Default)]
pub struct Town {
    /// Full, able to pay for a House, and no place for one.
    pub boxed: bool,
    boxed_since: u64,
    /// It happened before.
    narrow: bool,
    /// The gold an age waits for: the Market leaves it alone.
    purse: u32,
    /// What the next age still lacks: food, gold.
    lack: (u32, u32),
    saving_since: u64,
    saving_off: u64,
    owed: Option<(B, u64)>,
    farm_goal: usize,
    rallies: BTreeMap<EntityId, TileCoord>,
    /// Kinds of soldiers we have or train: swords, spears, riders, rams.
    host: [usize; 4],
    bolts: usize,
    last_trade: [Option<(bool, u64)>; 3],
}

impl Town {
    /// Rams we own or train.
    pub fn rams(&self) -> usize {
        self.host[3]
    }
}

/// Steel in the order it is wanted: fewest Villagers, fewest soldiers, and whether its price is put
/// aside while a minute of harvest can bring it.
const STEEL: [(Tech, usize, usize, bool); 28] = [
    (Tech::ManAtArms, 0, 3, true),
    (Tech::LongSwordsman, 0, 8, true),
    (Tech::ScaleMailArmor, 24, 8, true),
    (Tech::Forging, 26, 9, true),
    (Tech::TwoHandedSwordsman, 0, 15, true),
    (Tech::Champion, 0, 18, true),
    (Tech::ChainMailArmor, 40, 16, true),
    (Tech::IronCasting, 45, 20, true),
    (Tech::PlateMailArmor, 0, 40, true),
    (Tech::BlastFurnace, 0, 40, true),
    (Tech::Squires, 40, 20, false),
    (Tech::Arson, 40, 24, false),
    (Tech::Pikeman, 45, 25, false),
    (Tech::Fletching, 90, 40, false),
    (Tech::CappedRam, 60, 40, false),
    (Tech::Gambesons, 60, 40, false),
    (Tech::LightCavalry, 90, 60, false),
    (Tech::Conscription, 100, 60, false),
    (Tech::BodkinArrow, 120, 70, false),
    (Tech::Masonry, 110, 70, false),
    (Tech::Bloodlines, 100, 80, false),
    (Tech::Halberdier, 100, 80, false),
    (Tech::SiegeRam, 100, 80, false),
    (Tech::MurderHoles, 120, 80, false),
    (Tech::GuardTower, 150, 90, false),
    (Tech::Hussar, 140, 100, false),
    (Tech::Architecture, 160, 115, false),
    (Tech::Hoardings, 150, 100, false),
];

impl Ai {
    fn lacks(v: &View<'_>, tech: Tech) -> bool {
        v.w
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|r| r.tech == tech))
    }

    /// The building where this can be studied now, if anything allows it.
    pub fn desk(&self, v: &View<'_>, tech: Tech, queue: usize) -> Option<EntityId> {
        if v.eco.has_researched(tech) || self.banned(TECH, tech as u64)
            || v.studying(tech) || Self::lacks(v, tech)
        {
            return None;
        }
        // The techs of single peoples stand only in the table of their own civilisation.
        let civ = v.w.civilisation();
        let row = civ
            .and_then(|c| c.technologies().iter().find(|r| r.tech == tech))
            .or_else(|| rules::technology(tech))?;
        let ready = civ
            .map_or_else(
                || row.prerequisite.is_none_or(|p| v.eco.has_researched(p)),
                |c| c.meets_technology_prerequisite(row, &v.techs),
            );
        if row.age > v.age || !ready {
            return None;
        }
        v.desks[row.building as usize]
            .filter(|&(length, _)| length <= queue)
            .map(|(_, id)| id)
    }

    pub fn run_town(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let (n, men) = (v.count, v.men.len());
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries.map(|d| d as usize);
        let castle = v.castle();
        let dark = v.age == Age::Dark;
        let free = v.eco.free_population() as usize;
        let farmless = !v.can(B::Farm);
        self.lanes(v);
        self.survey(v);
        self.timber_supply(v);
        self.quotas(v);

        // --- What is going on.
        let alarm = v
            .foes
            .iter()
            .filter(|e| self.armed(v, e) && near(e.tile(), v.home, 38))
            .take(40)
            .count();
        let bleeding = self.losses.len() >= 2;
        let danger = self.war.danger();
        let tight = v.can(B::Market) && v.total(B::Market) == 0 && v.now > 240
            && self.land.wood < 1300;
        // A Feudal market can buy the rest of the wood. Lock in the
        // first one before spending 150 on a smith or another 100 on
        // a mining camp. Keep trying if the timber trickles in slowly.
        let trade_first = v.age == Age::Feudal && v.can(B::Market)
            && v.total(B::Market) == 0 && v.done(B::Mill) > 0;
        let dry = v.done(B::Market) > 0 && self.lumber_short(v);
        let hard = self.treeless(v);
        let idle = v.v.iter().filter(|u| u.idle()).count();
        let starving = v.now > 170 && s.food < 120 && r[0] < 8 + n;
        let ageing = [Tech::FeudalAge, Tech::CastleAge, Tech::ImperialAge]
            .into_iter()
            .find(|t| v.studying(*t));
        self.count_host(v);

        self.shelter(v, o);
        self.run_court(v, o);
        self.through_the_hall(v, o);
        self.finish(v, o);
        if v.count >= 3 {
            self.hunt(v, o);
        }

        // --- 1. Men for the gate, before everything.
        let screen = if castle {
            alarm.min(24)
        } else if dark {
            0
        } else if alarm > 1 || bleeding {
            (alarm + alarm / 3 + 3).min(24)
        } else if alarm > 0 || v.now > 1500 {
            6
        } else if v.now > 1200 {
            4
        } else {
            0
        };
        let defend = men < screen && (alarm > 0 || bleeding);
        if defend {
            self.train(v, o, true);
        }

        // --- 2. The next age: its whole price is put aside as soon as it is near.
        let ready = |tech: Tech| {
            rules::technology(tech)
                .is_some_and(|row| {
                    row.building_kinds.iter().filter(|k| v.done(**k) > 0).count()
                        >= row.building_count
                })
        };
        let next = match v.age {
            Age::Dark if n >= 17 || (n >= 14 && s.food >= 520) => Some(Tech::FeudalAge),
            Age::Feudal if (alarm <= men + 2 || s.food >= 950)
                && (n >= 22 || (n >= 17 && s.food >= 680)) => Some(Tech::CastleAge),
            Age::Castle if (n >= 66 && men+v.monks.len() >= 14 && v.towns.len() >= 3
                || n >= 41 && men+v.monks.len() >= 13 && (hard || v.now >= 2190
                    || n >= 58 && v.now >= 1800 && r[2] >= 210 && r[0] >= 340)
                || n >= 58 && v.towns.len() >= 2 && men >= 8 && men + v.monks.len() >= 11
                    && v.now >= 1810 && (r[0] >= 260 || s.food >= 340)
                    && (r[2] >= 145 || s.gold >= 330))
                && danger < 0.65 * men as f64 => Some(Tech::ImperialAge),
            _ => None,
        }
            .filter(|t| ready(*t) && ageing.is_none() && !self.banned(TECH, *t as u64));
        let mut saving = false;
        let mut click = None;
        self.town.purse = 0;
        self.town.lack = (0, 0);
        if let Some(tech) = next && !(defend && castle) {
            let cost = v.tech_cost(tech);
            saving = if castle {
                self.near_enough(v, cost, if n >= 92 { 5.0 } else { 3.75 })
            } else {
                // While the price is far off another Villager pays for himself.
                s.food * 2 >= cost.food || n >= if dark { 20 } else { 25 }
            };
            if saving {
                self.town.purse = cost.gold;
                self.town.lack = (
                    cost.food.saturating_sub(s.food),
                    cost.gold.saturating_sub(s.gold),
                );
                let yard = v.b.iter().find(|b| b.kind() == B::TownCenter && b.idle());
                if o.has(cost) && let Some(town) = yard {
                    eprintln!("{}s {tech:?} with {n} Villagers, {men} men", v.now);
                    let order = Order::Research {
                        building: town.id(),
                        tech,
                    };
                    self.send(o, order, "age", TECH, tech as u64);
                    click = Some(town.id());
                }
                o.save(cost);
            }
        }

        // Save for the sword upgrades while the last prerequisite is
        // still in the queue. Withhold the price from the market too.
        // Do this ahead of trade carts, blacksmith and cavalry upgrades.
        let improve=if !saving && !defend && v.castle() && (men>=3 || n>=44) {
            self.promote_line(v,o)
        }else{None};
        if let Some(cost)=improve {self.town.purse=cost.gold;}
        let promote = improve.is_some() || v.age == Age::Imperial && men >= 15 && !defend
            && self.town.host[0] >= 9 && danger < 0.65 * men as f64
            && (r[2] >= 80 || s.gold > 300) && self.swords(v, o);
        // A realm with plenty of housing can also run out of fields.
        // Keep one wood purchase ahead of the army while miners are
        // bringing in more gold and we have some defenders to spare.
        let failing = hard && n >= 65 && men >= 32 && s.wood < 65
            && v.total(B::Farm) * 3 < n && r[2] >= 55 && s.food < 700
            && danger * 1.5 < men as f64 && !farmless;
        if dry && !saving && !promote && castle && s.wood < 105 && s.gold < 450
            && r[1] < 180 && (free < 8 || failing)
        {
            let fee = if v.eco.has_researched(Tech::Guilds) { 115 } else { 130 };
            let price = u32::from(v.eco.market_prices().wood) * fee / 100;
            if s.gold < price + 55 && r[1] < n * 2 && (s.wood < 65 || !hard) {
                o.bank.gold = o.bank.gold.saturating_sub(price);
            }
        }
        let imperial = v.age == Age::Castle && ageing.is_none() && n >= 52;
        // Even a full treasury cannot buy Imperial before the schools exist.
        // Leave the gold available to the army on badly cramped starts.
        let prepare = imperial && !saving && !defend && danger < 5.0 && !hard
            && (v.towns.len() >= 3 || v.now >= 2210
                || n >= 57 && v.towns.len() >= 2 && v.now >= 1770)
            && v.total(B::SiegeWorkshop) + v.total(B::Monastery) + v.total(B::University) + v.done(B::Castle)
                >= 2 && men >= 10 && n >= 55 && r[2] >= 75 && v.done(B::Barracks) >= 2;
        if prepare {
            self.town.purse = v.tech_cost(Tech::ImperialAge).gold;
            o.bank.gold = o.bank.gold.saturating_sub(self.town.purse);
        }

        // --- 3. The land: nothing a grown town buys is worth more than another town.
        let pressed = danger > 0.7 * men as f64 + 3.0;
        // On bare land every bought plank went into the next field, and a realm with 400 food to
        // spare lived in one town until minute 40. The wood of the second town comes first.
        let anchor = self.anchor(v) && !defend && danger < 3.0;
        let mut held = 0;
        if anchor {
            if free < 3 && v.total(B::House) == v.done(B::House) {
                self.build(v, o, B::House, v.home, 20, 2);
            }
            held = o.bank.wood.min(v.building_cost(B::TownCenter).wood);
            o.bank.wood -= held;
        }
        // The wood of a town must never keep the people of the others without a roof.
        if hard && n >= 30 && (idle >= 4 || r[2] < n * 4) {
            // A new lode for the idle miners takes priority over the
            // next wave of farms that the old mine could not sustain.
            self.camps(v, o, R::Gold);
        }
        // Even a realm buying every plank needs tools for defence.
        // Gold can support a Monastery before we have enough timber
        // for a third town. Don't let a series of remote logging camps
        // preempt both schools while a large economy stands unarmed.
        let small = castle && v.towns.len() >= 2 && n >= 30 && n < 80;
        let schools_due = small && !defend && v.eco.free_population() > 2
            && (r[0] > 170 || s.food >= 225)
            && (r[2] >= 135 || s.gold >= 190 || hard)
            && (hard || dry && n >= 35);
        if schools_due {
            let at = self.gate(v);
            if v.total(B::Monastery) == 0 && v.can(B::Monastery) && r[2] >= 145 {
                self.build(v, o, B::Monastery, at, 17, 3);
            } else if v.total(B::Barracks) == 0 {
                self.build(v, o, B::Barracks, at, 18, 3);
            } else if v.done(B::Barracks) > 0 && n >= 48 && v.total(B::SiegeWorkshop) == 0
                && v.done(B::Monastery) > 0 && v.done(B::Blacksmith) > 0 {
                self.build(v, o, B::SiegeWorkshop, at, 18, 3);
            }
        }
        if dry && n >= 18 && v.total(B::Market) != 0
            && self.timber.stock < 155 && self.mines.seats >= 5
            && v.done(B::Mill) > 0 && v.total(B::Blacksmith) > 0
            && v.total(B::Farm) * 2 + 3 < n && s.food < 370 && !farmless
        {
            self.renew(v, o);
            self.field(v, o);
        }
        if dry
            || (n >= 14 && self.timber.stock < 310
                && (!trade_first || s.wood < 80 && r[1] < 40))
        {
            self.lumber(v, o);
            self.pioneer(v, o);
            if castle && dry {
                self.renew(v, o);
                if (!hard || v.total(B::Farm) < 11 || r[0] < 235) && !farmless
                    && v.total(B::Farm) < n * 2 / 5
                    && (s.food < if v.towns.len() < 3 { 115 } else { 295 }
                        || r[0] < n * 4)
                {
                    self.field(v, o);
                }
            }
        }
        if castle && free < 3 && v.total(B::House) <= v.done(B::House)+(v.eco.population().saturating_sub(v.eco.population_cap())/5).min(6) as usize {
            self.build(v, o, B::House, v.hold(v.home), 20, 2);
        }
        // A few fields before both, or the wood of schools and towns lets the old ones die out.
        let lag = v.towns.len() >= 3 && !hard && n < 180 && r[0] < n * 8
            && v.total(B::Farm) < n * 36 / 100 && s.food < 370;
        if castle && !pressed && !farmless
            && (lag || s.food < 160 && v.total(B::Farm) < (n / 4).min(40))
        {
            self.field(v, o);
        }
        // A mining camp and both prerequisites precede speculative
        // expansion. Housing, emergency crops and the first towns still win.
        if castle && n >= 34 && v.towns.len() >= 2 && s.gold < 565 && r[2] < n * 4
            && (!dry || self.land.gold_room == 0)
        {
            self.camps(v, o, R::Gold);
        }
        // A monastery costs less wood than a university. It opens
        // Imperial alongside the workshop while paying for early defence
        // out of gold alone. A second school also helps on two-town starts.
        let compact = hard && n>=37 && r[0]>205 && r[2]>155;
        let nearby=self.known.values().any(|k| matches!(k.kind,B::LumberCamp|B::MiningCamp|B::Mill) && near(k.at(),v.home,105));
        let missions = nearby && n >= 31 && v.towns.len() >= 2 && !hard
            && (r[2] >= 100 || s.gold >= 190) && (s.food >= 185 || r[0] >= 265);
        let paved = missions || n>=36 && (v.towns.len()>=3 || nearby && v.towns.len()>=2 && s.gold>=170)
            || n>=45 && v.towns.len()>=2 || n>=57;
        if castle && v.done(B::Blacksmith)>0 && (paved || compact) {
            let at=self.gate(v);
            if v.total(B::Monastery)==0 && (missions || v.done(B::Barracks)>0 || nearby && s.gold>=175) && v.can(B::Monastery) {
                self.build(v,o,B::Monastery,at,15,3);
            } else if (n>=48 || compact) && v.total(B::Barracks)>=2 && !pressed {
                if v.total(B::SiegeWorkshop)==0 {
                    self.build(v,o,B::SiegeWorkshop,at,18,3);
                } else if v.total(B::University)==0 && (v.total(B::Monastery)==0 ||
                    v.age==Age::Imperial && n>=95 && !hard && s.wood>330) {
                    self.build(v,o,B::University,v.home,18,3);
                }
            }
        }
        // Schools before the next town: 150 Villagers with one Barracks lost to forty swords.
        let bars = v.total(B::Barracks);
        // The second Monastery rarely wins the wood left at the end
        // of a mature town's budget. Build it on the next front while
        // replacements are actually constrained by the first school.
        if castle && !pressed && !hard && v.done(B::Monastery) >= 1
            && v.total(B::Monastery) == v.done(B::Monastery)
            && v.total(B::Monastery) < (1 + n / 92).min(6)
            && v.monks.len() >= 4 && (men + 8) / 5 > v.monks.len()
            && r[2] >= 240 && s.gold >= 130 && r[1] > 300 && n >= 92
            && v.done(B::Barracks) >= 4 && free >= 6
        {
            let at = v.hold(self.war.front().unwrap_or(v.home));
            self.build(v, o, B::Monastery, at, 16, 3);
        }
        // Keep enough non-gold production available when the last
        // working mine is running out.
        let poor = castle && n >= 70 && r[2] < n * 2 && s.gold < 260;
        let cavalry = v.can(B::Stable) && self.doctrine.stables;
        let heavy = self.doctrine.heavy;
        let remounts = if heavy && n>=55 {
            1+n/26
        } else if poor && n>=75 {1+n/31}
        else if n>=145 {n/50+1}
        else {usize::from(n>=80)};
        if cavalry && castle && bars >= if heavy {2} else {3}
            && (!hard || (s.food >= 645 && v.total(B::Stable) == 0))
            && v.total(B::Stable) < remounts
            && v.total(B::Stable) <= v.done(B::Stable) + n / 160
            && (n >= 95 || poor || s.wood > 420 || heavy && n>=55)
            && (s.food > 135 || n >= 110 || s.wood >= 460)
        {
            let at = v
                .towns
                .get(v.total(B::Stable) % v.towns.len().max(1))
                .copied()
                .unwrap_or(v.home);
            self.build(v, o, B::Stable, at, 18, 3);
        }
        if castle && n >= 35 && (!hard || bars < 3 || r[0] > bars * 130)
            && bars
                < (n / if v.age == Age::Castle && n >= 65 { 30 } else { 22 })
                    .clamp(1, 14) && bars <= v.done(B::Barracks) + n / 90
        {
            self.build(v, o, B::Barracks, self.gate(v), 20, 3);
        }
        if castle && !pressed && !saving && !prepare && !promote
            && (n >= 55 && v.towns.len() >= 3
                && (n < 71 || v.age == Age::Imperial || n > 95)
                || hard && n >= 38 && v.towns.len() >= 2 && r[2] >= 175 && r[0] >= 180)
        {
            self.caravans(v, o);
        }
        self.stronghold(v,o);
        o.bank.wood += held;
        self.settle(v, o, pressed || (imperial && v.towns.len() >= 5 && s.wood < 500));

        // --- 4. What pays for itself, then steel, then engines.
        let share = if n < 56 {
            n / 6
        } else if n < 105 {
            n / 4
        } else if n < 160 {
            n / 2
        } else {
            n * 7 / 10
        };
        let army_owed = castle
            && men < if alarm == 0 && !bleeding { share } else { share.max(n * 2 / 5) }
            && men < ARMY;
        let settled = ageing == Some(Tech::CastleAge);
        if !defend && !dark && (castle || settled) && !promote {
            self.learn_trades(v, o, r, !saving && (!army_owed || n < 55));
        }
        if !defend && !promote && !dark && (men >= 8 || (men >= 3 && !saving)) {
            self.study(v, o);
        }
        self.ministry(v,o,defend || danger>4.0,saving || prepare || promote);
        let deploy = v.age == Age::Imperial || ageing == Some(Tech::ImperialAge)
            || defend || men >= 36 || v.now >= 2420;
        if castle && deploy && (!hard || s.wood >= 370) && men >= 13 && n >= 48
            && (!saving || defend) && !promote && free >= 2
        {
            self.artillery(v, o, defend || danger > 12.);
        }

        if !saving && !prepare && !promote {
            self.find_courts(v, o);
            self.retainers(v, o);
        }
        if army_owed && !defend && (!promote || alarm > 4 || men < 18) {
            self.train(v, o, false);
        }

        // --- 5. Villagers without a pause, in every town. A Villager counts for the realm as much
        // as the food he costs and brings in more, so nothing but hunger ends this.
        let queued: usize = v
            .b
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let cap = match v.age {
            Age::Dark => 22,
            Age::Feudal => if v.total(B::Market) == 0 && v.now > 1100 { 34 } else { 26 }
            _ if n >= 45 && idle * 5 > n && dry => 0,
            _ if n >= 70 && idle * 3 > n => 0,
            _ if hard => {
                (v.total(B::Farm) + self.work.census[2] + self.work.census[3] + 13)
                    .max(38)
            }
            _ => (110 + 50 * v.towns.len()).min(PEOPLE),
        };
        let cap = if n >= 105 && men * 3 < n
            && (danger >= 8. || (n > 185 && s.wood < 180 && s.food < 490))
        {
            0
        } else {
            cap
        };
        let mut planned = n + queued;
        let mut yard_free = false;
        for town in v.b.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            if dark && (10..19).contains(&n) && queue <= 1
                && self.desk(v, Tech::Loom, 1) == Some(town.id()) && o.bank.food >= 85
                && o.pay(v.tech_cost(Tech::Loom))
            {
                let order = Order::Research {
                    building: town.id(),
                    tech: Tech::Loom,
                };
                self.send(o, order, "loom", TECH, Tech::Loom as u64);
                continue;
            }
            // One Town Center keeps its yard free for the click.
            if saving && !yard_free {
                yard_free = true;
                continue;
            }
            if Some(town.id()) == click {
                continue;
            }
            if queue < 1 + usize::from(o.bank.food > if castle { 155 } else { 85 })
                && planned < cap && o.pay(v.unit_cost(U::Villager))
            {
                planned += 1;
                let order = Order::Train {
                    building: town.id(),
                    kind: U::Villager,
                };
                self.send(o, order, "villager", NONE, 0);
            }
        }

        // --- 6. What the town cannot live without.
        if v.total(B::TownCenter) == 0 {
            let at = v.v.first().map_or(v.home, |u| u.tile());
            self.build(v, o, B::TownCenter, at, 30, 8);
        }
        let open_house = v.total(B::House) - v.done(B::House);
        let full = free == 0 && open_house == 0;
        let schools = v.done(B::Barracks) + v.done(B::SiegeWorkshop) + v.done(B::Stable);
        let makers = v.towns.len() + if castle { schools } else { schools.min(2) };
        let lost=v.eco.population().saturating_sub(v.eco.population_cap()) as usize;
        let margin = lost + if hard {
            3 + makers.min(6)
        } else if castle {
            (3 + makers + makers / 3).min(106)
        } else {
            3
        };
        let house = free + 5 * open_house < margin && open_house < 2 + makers / 4;
        // Houses of a large realm stand round all its Town Centers.
        let turn = (v.now / 6) as usize % v.towns.len().max(1);
        let suburb = if n < 45 {
            v.home
        } else {
            v.towns.get(turn).copied().unwrap_or(v.home)
        };
        if trade_first && (n >= 15 || s.food >= 300) {
            self.build(v, o, B::Market, v.home, 24, 4);
        }
        if (full || (house && !castle)) && (ageing.is_none() || free == 0) {
            self.build(v, o, B::House, suburb, 20, if full { 2 } else { 1 });
        }
        if !full || v.now < 40 || s.wood < 25 || n > 60 {
            self.town.boxed_since = v.now;
        }
        // Once shut in, a town is shut in again with every House.
        let wait = if self.town.narrow { 8 } else { 30 };
        self.town.boxed = v.now > self.town.boxed_since + wait;
        if self.town.boxed {
            self.town.narrow = true;
            self.clear_plot(v, o);
            self.bridge_out(v, o);
        } else if self.town.narrow && n <= 60 && free <= 2 && open_house == 0
            && s.wood >= 25 && self.banned(KIND, B::House as u64)
        {
            // The next plot is cleared before the last bed is taken.
            self.clear_plot(v, o);
        }
        // On a narrow shelf the first plots belong to Houses.
        if v.total(B::LumberCamp) == 0 && n >= 5 && (!self.town.narrow || n >= 16) {
            self.first_camp(v, o, R::Wood);
        }
        if v.total(B::Mill) == 0 && n >= 7 {
            self.first_camp(v, o, R::Food);
        }
        if v.total(B::MiningCamp) == 0 && (ageing == Some(Tech::FeudalAge) || !dark)
            && !(tight && s.wood < 175 && self.timber.stock < 400 && s.gold > 40)
            && (self.land.gold_room < 5 || ageing == Some(Tech::CastleAge) || castle)
        {
            self.first_camp(v, o, R::Gold);
        }
        self.coast(v, o);
        // Both buildings the Castle Age asks for come before spare fields and camps.
        if !dark && !castle && ageing.is_none() && v.done(B::Mill) > 0
            && (tight || n >= 16 || s.food >= 320)
        {
            if v.total(B::Market) == 0 && !trade_first {
                self.build(v, o, B::Market, v.home, 24, 4);
            }
            if v.total(B::Blacksmith) == 0
                && (!trade_first || self.banned(KIND, B::Market as u64))
            {
                self.build(v, o, B::Blacksmith, v.home, 22, 4);
            }
        }
        if v.done(B::Mill) > 0 && v.total(B::LumberCamp) > 0
            && (v.total(B::Market) > 0 || self.timber.stock < 270)
        {
            self.lumber(v, o);
        }
        if house && castle && !full {
            self.build(v, o, B::House, suburb, 22, 1);
            // A great realm fills more than one House in two seconds.
            if (s.wood > 600 || n > 235 && s.wood > 125) && n > 150 && open_house < makers / 4 {
                self.bans.remove(&(KIND, B::House as u64));
                let next = v.towns.get((turn + 1) % v.towns.len().max(1)).copied();
                self.build(v, o, B::House, next.unwrap_or(v.home), 22, 1);
            }
        }

        // --- The existing fields, then expansion and military capital.
        let farms = v.total(B::Farm);
        let goal = self.work.target[0];
        let wild = if v.castle() { 0 } else { (self.land.wild / 120) as usize };
        self.town.farm_goal = if farmless {
            0
        } else if dark && ageing.is_none() && n < 11 && !starving {
            0
        } else if !castle {
            let base = goal.saturating_sub(wild);
            // After the age click a farm that has to wait for wood
            // can compete directly with the foundation of the next town.
            let base = if ageing == Some(Tech::CastleAge) && r[0] > 170
                && s.food > 240 && s.wood < 335 { base.min(7) } else { base };
            if ageing == Some(Tech::FeudalAge) && s.wood < 345 {
                base.min(if !starving && r[0] > n * 9 && s.food > 140 { 2 } else { 4 })
            } else if v.total(B::Market) == 0 {
                base.min(if dark { 4 } else { 6 })
            } else {
                base
            }
        } else if s.food > 1600 {
            n * 2 / 5
        } else {
            goal.max(n * 53 / 100) + n / 30
        };
        if castle && !dry || !castle && v.total(B::Blacksmith) > 0 {
            self.renew(v, o);
        }
        let urgent = farms < self.town.farm_goal
            && (starving || (castle && s.food < 600 && farms < n * 44 / 100));
        if urgent && self.field(v, o) && s.food < 250 && farms < n * 39 / 100 {
            // Do not wait for six separate foundations while two crops are dying out.
            self.field(v, o);
        }
        if castle && !tight && n >= 26 {
            self.camps(v, o, R::Stone);
        }
        self.ladder(v, o, ageing, tight);
        if !defend
            && (men < screen
                || (ageing == Some(Tech::CastleAge) && men < 4 && o.bank.food >= 180))
        {
            self.train(v, o, false);
        }
        if castle {
            self.camps(v, o, R::Gold);
        }
        if castle {
            if !hard || s.wood > 300 || r[0] > 1050 {
                self.kit(v, o);
                self.develop(v, o, n);
            }
        }
        let rows = if n > 235 && s.wood > 135 { 2 } else { 1 };
        for _ in 0..rows {
            let laid = self.land.pending.iter().filter(|(k, _)| *k == B::Farm).count();
            if n > 235 && laid == 1 && s.wood > 135 {
                self.bans.remove(&(KIND, B::Farm as u64));
            }
            if farms + laid >= self.town.farm_goal || !self.field(v, o) {
                break;
            }
        }
        self.trade(v, o, saving || promote, dry, farmless);
        if castle && !defend && (!promote || o.bank.food > 170)
            && (!army_owed || o.bank.food > 220)
        {
            // Reserve enough for another round of workers when the current
            // yard queues empty. A queued soldier cannot be eaten.
            if n < 115 && men >= share && danger < 4.0 && !bleeding && planned < cap {
                o.bank.food = o
                    .bank
                    .food
                    .saturating_sub((v.towns.len() as u32 * 33).min(220));
            }
            self.train(v, o, false);
        }
        self.dispatch(v, o);
        self.rally(v, o);
    }

    /// One purchase covers every existing and future unit on the line.
    /// The estimate bounds how long the rest of the economy waits.
    fn swords(&mut self, v: &View<'_>, o: &mut Out<'_>) -> bool {
        let line = [Tech::TwoHandedSwordsman, Tech::Champion];
        let Some(tech) = line
            .into_iter()
            .find(|t| {
                !Self::lacks(v, *t) && !v.eco.has_researched(*t) && !v.studying(*t)
            }) else {
            return false;
        };
        let c = v.tech_cost(tech);
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        if u64::from(c.food.saturating_sub(s.food)) > r[0] * 2
            || u64::from(c.gold.saturating_sub(s.gold)) > r[2] * 3
            || self.banned(TECH, tech as u64)
        {
            return false;
        }
        let desk = self.desk(v, tech, 3);
        if desk.is_none()
            && !(v.studying(Tech::TwoHandedSwordsman) || v.studying(Tech::LongSwordsman))
        {
            return false;
        }
        if let Some(building) = desk && o.has(c) {
            self.send(o, Order::Research { building, tech }, "sword", TECH, tech as u64);
            // The public queue will change on the next decision.
            self.ban(TECH, tech as u64, v.now + 1);
            o.busy.insert(building);
        }
        self.town.purse = c.gold;
        o.save(c);
        true
    }

    /// An age is saved for only when its price is close at the present income.
    fn near_enough(&mut self, v: &View<'_>, price: Stockpile, reach: f64) -> bool {
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        let wait = |need: u32, have: u32, flow: u64| {
            f64::from(need.saturating_sub(have)) / (flow as f64).max(1.0)
        };
        let far = wait(price.food, s.food, r[0]).max(wait(price.gold, s.gold, r[2]));
        if v.now < self.town.saving_off || far > reach {
            self.town.saving_since = 0;
            return false;
        }
        if self.town.saving_since == 0 {
            self.town.saving_since = v.now;
        }
        if v.now > self.town.saving_since + 200 {
            self.town.saving_since = 0;
            self.town.saving_off = v.now + 60;
            return false;
        }
        true
    }

    fn ladder(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        ageing: Option<Tech>,
        tight: bool,
    ) {
        let n = v.count;
        let s = v.eco.stockpile();
        let dark = v.age == Age::Dark;
        let castle = v.castle();
        let has = |k: B| v.total(k);
        let stranded = dark && n >= 15 && v.done(B::Mill) > 0
            && v.total(B::LumberCamp) == 0 && s.food > 300;
        let feudal = !dark || ageing == Some(Tech::FeudalAge) || stranded;
        let gold = if self.land.gold_room == 0 && has(B::MiningCamp) == 0 && feudal
            && self.due("first gold", v.now, 4)
        {
            v.w
                .resources_in(Some(R::Gold), super::around(v.home, 42))
                .into_iter()
                .filter(|g| !self.cursed(g.tile, 5))
                .min_by_key(|g| (distance_squared(g.tile, v.home), g.id))
                .map(|g| g.tile)
        } else {
            None
        };
        let spare = !dark && !castle && !(v.can(B::Blacksmith) && v.can(B::Market));
        let bar = has(B::Barracks);
        let two = has(B::TownCenter) >= 2;
        if self.treeless(v) && bar >= 2 {
            return;
        }
        let soldiers_first = feudal && !dark && !tight
            && (self.losses.len() >= 2 || v.now > 1440 || self.war.danger() > 2.5);
        let list: [(B, bool); 13] = [
            // Market and Blacksmith open the Castle Age; the Barracks waits for the click, unless
            // somebody comes.
            (B::Barracks, bar == 0 && (stranded || soldiers_first)),
            (B::MiningCamp, gold.is_some() && !tight),
            (B::Market, !dark && has(B::Market) == 0 && v.done(B::Mill) > 0),
            (B::Blacksmith, !dark && has(B::Blacksmith) == 0),
            (B::Barracks, bar == 0 && (castle || ageing == Some(Tech::CastleAge))),
            (B::ArcheryRange, spare && has(B::ArcheryRange) == 0),
            (B::Stable, spare && has(B::Stable) == 0),
            (B::Barracks, castle && two && n >= 43 && bar < 2),
            (B::SiegeWorkshop, castle && two && n >= 65 && has(B::SiegeWorkshop) == 0),
            (
                B::Barracks,
                castle && bar < (n / if v.age == Age::Castle { 27 } else { 18 }).min(14),
            ),
            (
                B::University,
                castle && n >= 64 && has(B::University)+has(B::Monastery)+v.done(B::Castle)==0,
            ),
            (B::Stable, castle && n >= 150 && has(B::Stable) == 0),
            (B::Blacksmith, castle && n >= 120 && has(B::Blacksmith) < 2),
        ];
        let want = list
            .iter()
            .find(|(k, missing)| *missing && v.can(*k) && !self.banned(KIND, *k as u64))
            .map(|x| x.0);
        let Some(kind) = want else {
            self.town.owed = None;
            return;
        };
        // A debt that is not paid in two and a half minutes steps aside for a while.
        match self.town.owed {
            Some((old, since)) if old == kind => {
                if v.now > since + 150 && (kind != B::Market || v.castle()) {
                    self.town.owed = None;
                    self.ban(KIND, kind as u64, v.now + 70);
                    return;
                }
            }
            _ => self.town.owed = Some((kind, v.now)),
        }
        let (at, reach, hands) = match kind {
            B::MiningCamp => (gold.unwrap_or(v.home), 5, 3),
            B::Barracks => (self.gate(v), 20, 3),
            _ => (v.home, 24, 4),
        };
        self.build(v, o, kind, at, reach, hands);
    }

    /// Where the next school stands: every second one in the town next to the war, the others in
    /// turn, always on the side that looks at the enemy.
    pub fn gate(&self, v: &View<'_>) -> TileCoord {
        let bars = v.total(B::Barracks);
        let front = self.war.front().unwrap_or(v.home);
        let base = if bars % 2 == 1 || v.towns.len() < 2 {
            v.hold(front)
        } else {
            v.towns.get(bars / 2 % v.towns.len()).copied().unwrap_or(v.home)
        };
        toward(
            base,
            if front == v.home { TileCoord::new(base.x + 9, base.y) } else { front },
            10,
        )
    }

    /// Everything a grown town wants more of, one at a time.
    fn develop(&mut self, v: &View<'_>, o: &mut Out<'_>, n: usize) {
        let s = v.eco.stockpile();
        let resting = v.b.iter().filter(|b| b.kind() == B::Barracks && b.idle()).count()
            >= 2;
        let rich = s.food > 1200 && s.wood > 400;
        let schools = (n / 8).clamp(4, 90) + if rich { 6 } else { 0 };
        let mut plans: Vec<(B, usize, usize)> = Vec::new();
        if v.age == Age::Castle && n >= 75 && v.done(B::Barracks) >= 3 {
            plans.push((B::SiegeWorkshop, 1, 3));
            plans.push((B::Monastery, 1, 3));
        }
        if (!resting || rich) && (n >= 95 || rich) {
            plans.push((B::Barracks, schools, 3));
        }
        if n >= 95 && s.wood >= 300
            && (s.gold > 180 || v.eco.state.recent_deliveries[2] > 300)
        {
            plans
                .insert(
                    0,
                    (B::SiegeWorkshop, 1 + n / 47 + (s.wood / 1700).min(7) as usize, 3),
                );
        }
        if n >= 76 && s.wood>205 && (s.gold>335 || v.eco.state.recent_deliveries[2]>n as u64*4) {
            let churches=(1+n/52).min(12);
            plans.insert(0,(B::Monastery,churches,3));
        }
        if n >= 115 && s.wood > 350 {
            plans.push((B::University, 1, 4));
            plans.push((B::Stable, 1 + n / 33, 3));
        }
        for (kind, wanted, hands) in plans {
            if v.total(kind) >= wanted || v.total(kind) > v.done(kind) + 1 + n / 150
                || !v.can(kind) || self.banned(KIND, kind as u64)
            {
                continue;
            }
            let front = v.hold(self.war.front().unwrap_or(v.home));
            let at = match kind {
                B::Barracks => self.gate(v),
                B::Castle if v.total(B::Castle) == 0 => self.court.seat.unwrap_or(v.home),
                B::Castle | B::SiegeWorkshop | B::Monastery => front,
                _ => v.home,
            };
            self.build(v, o, kind, at, 22, hands);
            break;
        }
    }

    fn learn_trades(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        r: [usize; 4],
        hold: bool,
    ) {
        let r = r.map(|d| d as f64);
        let total: f64 = r.iter().sum();
        let farms = v.done(B::Farm) as f64;
        let hard = self.treeless(v);
        let list = [
            (Tech::DoubleBitAxe, r[1].max(60.) * 0.2),
            (Tech::HorseCollar, farms.max(17.) * 3.2),
            (Tech::Wheelbarrow, if v.towns.len() >= 3 { total * 0.09 } else { 0. }),
            (Tech::BowSaw, r[1] * 0.18),
            (Tech::HeavyPlow, farms * if hard { 10.0 } else { 3.6 }),
            (Tech::GoldMining, r[2] * if hard { 0.25 } else { 0.18 }),
            (Tech::HandCart, if v.towns.len() >= 3 { total * 0.08 } else { 0. }),
            (
                Tech::GoldShaftMining,
                if v.count >= 74 || hard { r[2] * 0.15 } else { 0. },
            ),
            (Tech::StoneMining, if v.count >= 125 { r[3] * 0.2 } else { 0. }),
            (Tech::TwoManSaw, r[1] * 0.1),
            (Tech::CropRotation, farms * if hard { 8.0 } else { 2. }),
            (
                Tech::Guilds,
                if hard {
                    180.
                } else if v.count >= 130
                    && (self.lumber_short(v) || v.eco.stockpile().food > 650
                        || v.eco.stockpile().wood > 900)
                {
                    160.
                } else {
                    0.
                },
            ),
        ];
        let mut best: Option<(f64, Tech, EntityId)> = None;
        for (tech, gain) in list {
            let Some(place) = self.desk(v, tech, 2) else { continue };
            let c = v.tech_cost(tech);
            // Whatever repays its price within eight minutes comes before the next field.
            let worth = gain * 8.
                / f64::from(c.food + c.wood + c.gold + c.stone).max(1.);
            if worth > 1. && best.is_none_or(|b| worth > b.0) {
                best = Some((worth, tech, place));
            }
        }
        let Some((worth, tech, building)) = best else { return };
        let cost = v.tech_cost(tech);
        if o.pay(cost) {
            self.send(
                o,
                Order::Research { building, tech },
                "trade tech",
                TECH,
                tech as u64,
            );
        } else if hold && worth > 1.25 || worth > 1.7 && r[0] > 200. && v.count >= 30 || hard && tech == Tech::HeavyPlow && farms >= 10.
            || tech == Tech::CropRotation && farms >= 55.0 && r[1] > 270.
            || tech == Tech::Guilds && hard && r[0] > 440. && r[2] > 240.
        {
            o.save(cost);
        }
    }

    fn study(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let (s, r) = (v.eco.stockpile(), v.eco.state.recent_deliveries);
        let men = v.men.len();
        let mut held = 0;
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        let pikes = [(Tech::Pikeman, 0, 10, true), (Tech::Halberdier, 0, 30, true)];
        let riders = self.war.riders() >= 8;
        // A civilisation may give us a dozen native technologies. Only
        // upgrade the ones that improve the troops we're actually fielding.
        // This includes replacements for Champion and Paladin.
        let mut own: Vec<(Tech, usize, usize, bool)> = Vec::new();
        if let Some(c) = v.w.civilisation() {
            for row in c
                .technologies()
                .iter()
                .filter(|r| {
                    matches!(r.building, B::Barracks | B::Stable)
                        && r.civilisation_specific && !r.upgrades.is_empty()
                        && r.age <= v.age && !v.eco.has_researched(r.tech)
                        && !v.studying(r.tech)
                })
            {
                let need = if row.age == Age::Imperial { 10 } else { 5 };
                let served = v
                    .men
                    .iter()
                    .filter(|u| {
                        c.unit_profile(u.kind())
                            .is_some_and(|p| row.upgrades.contains(&p.line))
                    })
                    .take(need)
                    .count();
                if served == need {
                    own.push((row.tech, 0, need, true));
                }
            }
        }
        if v.done(B::Stable) > 0
            && (v.age == Age::Imperial || v.studying(Tech::ImperialAge))
        {
            own.push((Tech::LightCavalry, 72, 16, false));
        }
        if self.town.host[2] >= if self.doctrine.heavy {4}else{9} {
            own.extend([
                (Tech::Bloodlines, 64, 18, self.doctrine.heavy),
                (Tech::ScaleBardingArmor, 60, 16, self.doctrine.heavy),
                (Tech::Husbandry, 90, 35, false),

                (Tech::Hussar, 120, 75, false),
                (Tech::Cavalier, 75, 28, self.doctrine.heavy),
                (
                    Tech::Paladin,
                    105,
                    52,
                    r[0] > 1050 && r[2] > 440
                        && v
                            .men
                            .iter()
                            .filter(|u| u.kind() == U::Cavalier)
                            .take(16)
                            .count() == 16,
                ),
                (Tech::ChainBardingArmor, 100, 60, false),
                (Tech::PlateBardingArmor, 120, 110, false),
            ]);
        }
        if self.doctrine.siege && self.town.bolts >= 5 {
            own.push((Tech::SiegeEngineers, 105, 45, false));
            own.push((
                Tech::HeavyScorpion,
                130,
                65,
                self.town.bolts >= 17 && !self.lumber_short(v),
            ));
        }
        let first = pikes.into_iter().filter(|_| riders).chain(own);
        for (tech, people, army, hold) in first.chain(STEEL) {
            if matches!(tech, Tech::CappedRam | Tech::SiegeRam) && self.town.host[3] < 2
            {
                continue;
            }
            if v.count < people || men < army {
                continue;
            }
            if !hold && v.age == Age::Imperial && v.count < 155 && s.gold < 330
                && !matches!(
                    tech, Tech::Squires | Tech::Arson | Tech::Conscription |
                    Tech::Gambesons | Tech::LightCavalry | Tech::Husbandry |
                    Tech::ScaleBardingArmor
                )
            {
                continue;
            }
            if !hold && v.age == Age::Castle && v.count >= 65
                && !v.studying(Tech::ImperialAge)
                && !(tech == Tech::Pikeman && (riders || self.town.host[1] >= 13))
            {
                continue;
            }
            let Some(place) = self.desk(v, tech, 2) else { continue };
            if used.contains(&place) {
                continue;
            }
            let c = v.tech_cost(tech);
            if o.pay(c) {
                used.insert(place);
                let order = Order::Research {
                    building: place,
                    tech,
                };
                self.send(o, order, "steel", TECH, tech as u64);
            } else if hold && held < 2 && u64::from(c.food) <= u64::from(s.food) + r[0]
                && u64::from(c.gold) <= u64::from(s.gold) + r[2]
            {
                held += 1;
                o.save(c);
            }
        }
    }

    fn count_host(&mut self, v: &View<'_>) {
        let mut host = [0; 4];
        self.town.bolts = 0;
        let queued = v.b.iter().flat_map(|b| b.state.queued_units());
        for kind in v.men.iter().map(|u| u.kind()).chain(queued) {
            if super::battery::bolt(kind) {
                self.town.bolts += 1;
                continue;
            }
            let t = self.of(kind);
            let slot = if t.siege || kind == U::BatteringRam {
                3
            } else if t.rider {
                2
            } else if t.spear {
                1
            } else {
                0
            };
            host[slot] += usize::from(kind != U::Villager && kind != U::Steward);
        }
        self.town.host = host;
    }

    fn artillery(&mut self, v: &View<'_>, o: &mut Out<'_>, urgent: bool) {
        if v.done(B::SiegeWorkshop) == 0 || v.eco.state.food_upkeep_shortage
            || o.sent >= 47
        {
            return;
        }
        let options = v.options(B::SiegeWorkshop);
        let gun = options.iter().copied().find(|k| super::battery::bolt(*k));
        let ram = options
            .iter()
            .copied()
            .find(|k| rules::unit_profile(*k).line == U::BatteringRam)
            .or_else(|| {
                options
                    .iter()
                    .copied()
                    .find(|k| {
                        v
                            .w
                            .civilisation()
                            .and_then(|c| c.unit_profile(*k))
                            .is_some_and(|p| p.armed && p.range == 1)
                    })
            });
        self.war.ramless = ram.is_none();
        let m = v.men.len();
        let gold = v.eco.state.recent_deliveries[2] as usize;
        let rich = o.bank.wood > 850 && o.bank.gold > 360;
        let rams = (1 + m / 44).clamp(2, 27) + usize::from(rich) * 2;
        let wanted = if rich {
            m / 4 + 5
        } else if urgent || gold > v.count * 3 {
            m / 6 + 3
        } else {
            m / 10 + 2
        };
        let front = self.war.front().unwrap_or(v.home);
        let mut shops: Vec<_> = v
            .b
            .iter()
            .filter(|b| b.kind() == B::SiegeWorkshop && b.idle())
            .collect();
        shops.sort_unstable_by_key(|b| (distance_squared(b.center(), front), b.id()));
        let mut room = v.eco.free_population() as usize;
        for b in shops {
            if room == 0 || o.sent > 51 {
                break;
            }
            let ram_due = ram.is_some() && self.town.host[3] < rams && m >= 28
                && !urgent;
            let need = gun.is_some() && self.town.bolts < wanted.min(180);
            let wall = ram_due
                && (!need || m >= 38 && self.town.host[3] < 2
                    || self.town.bolts >= 2 + self.town.host[3] * 3);
            let Some(kind) = (if wall { ram } else if need { gun } else { None }) else {
                break;
            };
            let price = v.unit_cost(kind);
            let wood = if urgent || wall && self.town.host[3] < 2 || self.town.bolts < 3
            {
                25
            } else if m < 70 {
                95
            } else {
                125
            };
            let reserve = if wall && self.town.host[3] < 2 {
                0
            } else if self.town.bolts < 4 {
                40
            } else {
                145
            };
            if o.bank.wood < price.wood + wood || o.bank.gold < price.gold + reserve
                || !o.pay(price)
            {
                let income = v.eco.state.recent_deliveries;
                let gunner = !wall && self.town.bolts < 3 && self.town.host[3] >= 2
                    && v.towns.len() >= 4 && v.done(B::Farm) >= v.count / 3
                    && income[1] > 460 && income[2] > 250;
                if gunner
                    || wall && self.town.host[3] < 2 && m >= 32
                        && (!self.lumber_short(v) || income[1] > 300)
                {
                    o.save(price);
                }
                break;
            }
            if wall {
                self.town.host[3] += 1;
            } else {
                self.town.bolts += 1;
            }
            self.send(
                o,
                Order::Train {
                    building: b.id(),
                    kind,
                },
                "battery",
                NONE,
                0,
            );
            room -= 1;
        }
    }

    // Build the army using a common purse. Priorities change with
    // local ore capacity and the availability of Imperial upgrades.
    // Once the last ore runs out, keep the food-only line moving.
    pub fn train(&mut self, v: &View<'_>, o: &mut Out<'_>, defence: bool) {
        let n = v.count;
        let size = v.men.len();
        if v.eco.free_population() == 0
            || (v.eco.state.food_upkeep_shortage && size > 30)
            || (v.age == Age::Dark && size >= 3) || o.sent >= 62
        {
            return;
        }
        let front = self.war.front().unwrap_or(v.home);
        let mut makers: Vec<_> = v
            .b
            .iter()
            .filter(|b| {
                matches!(b.kind(), B::Barracks | B::Stable) && b.complete()
                    && !o.busy.contains(&b.id()) && b.state.production_queue.len() < 5
            })
            .collect();
        if makers.is_empty() {
            return;
        }
        let barracks = v.options(B::Barracks);
        let mounts = if v.done(B::Stable) == 0 {
            Vec::new()
        } else {
            v.options(B::Stable)
        };
        let civ = v.w.civilisation();
        let profile = |k| {
            civ.and_then(|c| c.unit_profile(k)).unwrap_or_else(|| rules::unit_profile(k))
        };
        let spear = barracks.iter().copied().find(|k| profile(*k).line == U::Spearman);
        let militia = barracks.iter().copied().find(|k| profile(*k).line == U::Militia);
        // Gold has a higher opportunity cost in a poor realm. A line
        // whose upgrades stop early can give way to a local alternative.
        let value = |k: U| {
            let c = v.unit_cost(k);
            let wood = if o.bank.wood < 200 { 24 } else { 10 };
            let gold = if o.bank.gold < 250 { 18 } else { 11 };
            let price = 10 * c.food + wood * c.wood + gold * c.gold;
            u64::from(profile(k).strength) * 10000 / u64::from(price.max(1))
        };
        let local = barracks
            .iter()
            .copied()
            .filter(|&k| {
                Some(k) != spear && profile(k).armed && !profile(k).siege && (v.unit_cost(k).wood==0 || o.bank.wood>=100 || militia.is_none())
            })
            .max_by_key(|k| (value(*k), *k));
        let preferred=if o.bank.gold<220 || v.eco.state.recent_deliveries[2] < n as u64*4 {
            self.doctrine.cheap.or(self.doctrine.native)
        }else{self.doctrine.native};
        let native=barracks.iter().copied().filter(|k|Some(profile(*k).line)==preferred && profile(*k).strength>=350)
            .max_by_key(|k|(value(*k),*k));
        let sword = if militia.is_some()
            && (!Self::lacks(v, Tech::Champion) || v.age < Age::Castle)
        {
            militia
        } else {
            native.or(local).or(militia)
        };
        let knight = mounts
            .iter()
            .copied()
            .filter(|&k| {
                let t = profile(k);
                let c = v.unit_cost(k);
                t.armed && t.range <= 1 && c.gold > 0 && c.wood == 0 && t.strength >= 600
            })
            .max_by_key(|k| (value(*k), *k));
        let elephant = knight.is_some_and(|k| profile(k).strength >= 2600);
        let horse = mounts
            .iter()
            .copied()
            .filter(|k| *k != U::Scout)
            .find(|k| {
                let c = v.unit_cost(*k);
                c.food > 0 && c.gold + c.wood == 0
            });
        let troops = [sword, spear, knight, horse];
        let prices = troops.map(|k| k.map(|u| v.unit_cost(u)));
        let [mut blades, mut pikes, mut mounted, _] = self.town.host;
        let mut planned = blades + pikes + mounted;
        let riders = self.war.riders();
        let quota = (riders * 2 / 3).min(size / 2 + 5);
        let ore = v.eco.state.recent_deliveries[2] as usize;
        let low = ore < n * 2 && o.bank.gold < 120;
        let rich = o.bank.gold > 540;
        let champion = sword == Some(U::Champion);
        let thin = sword.is_none() || elephant || self.doctrine.heavy
            || (v.age == Age::Imperial && Self::lacks(v, Tech::Champion));
        let prefer = mounted * if thin { 3 } else { 6 } < planned + 5
            && (low || thin || rich);
        makers
            .sort_unstable_by_key(|b| {
                let dist = distance_squared(b.center(), front);
                let behind = (b.kind() == B::Stable) != prefer;
                (b.state.production_queue.len(), behind, dist, b.id())
            });
        let mut room = v.eco.free_population() as usize;
        let mut batches: BTreeMap<U, Vec<EntityId>> = BTreeMap::new();
        for b in makers {
            if room == 0 || o.bank.food < 20 && o.bank.gold < 20 {
                break;
            }
            let age = v.age;
            let deep = match o.bank.food {
                1700.. => 5,
                780.. => 3,
                275.. => 2,
                _ => 1,
            };
            if b.state.production_queue.len() >= deep {
                continue;
            }
            let can = |i: usize| prices[i].is_some_and(|p| o.has(p));
            let slot = if b.kind() == B::Stable {
                // A gold rider costs nearly four swords' worth of gold.
                // Allow some in place of a line that stops short of
                // Champion, or use spare gold on the strongest available.
                let lavish = o.bank.gold > 375
                    && (o.bank.food < 490 || o.bank.gold > 750);
                let top = if self.doctrine.heavy {1} else if thin { 2 } else if champion { 6 } else { 4 };
                let need = mounted * top < planned + 5;
                let income = thin && ore > n * 2
                    && o.bank.gold > if elephant { 85 } else { 150 };
                if can(2)
                    && (lavish
                        || need && (income || o.bank.gold > 220 || defence && elephant))
                {
                    2
                } else if can(3)
                    && (low || o.bank.gold < 40 || o.bank.food > 400 || defence
                        || need && o.bank.food > 155)
                    && (mounted * 3 < planned * 2 + 9 || o.bank.gold < 24
                        || o.bank.food > 700)
                {
                    3
                } else {
                    continue;
                }
            } else if pikes < quota && can(1) {
                1
            } else if can(0) {
                0
            } else if can(1) {
                let drought = horse.is_none() && ore < n;
                let ample = o.bank.food > 425 && o.bank.wood > 480;
                let need = defence || drought || ample || pikes * 5 < planned + 15
                    || !v.castle();
                let seeds = if n > 60 && age >= Age::Castle && !defence {
                    65
                } else {
                    0
                };
                if !need || o.bank.wood < seeds
                    || (can(3) && prefer && o.bank.food < 170)
                {
                    continue;
                }
                1
            } else {
                continue;
            };
            let Some(kind) = troops[slot] else {
                continue;
            };
            if o.pay(prices[slot].unwrap_or_else(|| v.unit_cost(kind))) {
                match slot {
                    0 => blades += 1,
                    1 => pikes += 1,
                    _ => mounted += 1,
                }
                planned += 1;
                room -= 1;
                o.busy.insert(b.id());
                batches.entry(kind).or_default().push(b.id());
            }
        }
        self.town.host[0] = blades;
        self.town.host[1] = pikes;
        self.town.host[2] = mounted;
        for (kind, buildings) in batches {
            for ids in buildings.chunks(5) {
                self.send(
                    o,
                    Order::TrainBatch {
                        kind,
                        buildings: ids.to_vec(),
                    },
                    "recruits",
                    NONE,
                    0,
                );
            }
        }
    }

    /// Schools rally to the camp of the army, in the town next to the war.
    fn rally(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !self.due("rally", v.now, 16) {
            return;
        }
        for b in v
            .b
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(
                        b.kind(), B::Barracks | B::Stable | B::SiegeWorkshop | B::Castle
                    )
            })
        {
            if o.sent >= 56 {
                break;
            }
            let post = self.war.post(v, b.center());
            if self.town.rallies.get(&b.id()).is_some_and(|p| near(*p, post, 6)) {
                continue;
            }
            let at = self.standable(v, post);
            self.town.rallies.insert(b.id(), post);
            let Ok(ground) = WorldPosition::from_tile_center(at) else { continue };
            let order = Order::SetRally {
                building: b.id(),
                target: RallyTarget::Ground(ground),
            };
            self.send(o, order, "rally", NONE, 0);
        }
    }

    /// Each commodity keeps a direction for a while. Especially when a
    /// caravan of settlers wants stone, buying it back from the market a
    /// few seconds after selling it can spend a whole mine in commissions.
    fn deal(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        what: TradeResource,
        buy: bool,
        lots: u32,
    ) {
        let Some(market) = v.b.iter().find(|b| b.kind() == B::Market && b.complete())
        else {
            return;
        };
        let direction = &mut self.town.last_trade[what as usize];
        if direction.is_some_and(|(prev, t)| buy != prev && v.now < t + 65) {
            return;
        }
        *direction = Some((buy, v.now));
        let building = market.id();
        let order = Order::MarketTrade {
            building,
            resource: what,
            buy,
            lots,
        };
        self.send(o, order, if buy { "buy" } else { "sell" }, NONE, 0);
    }

    /// One town in the Castle Age, fed well enough to pay for the second before more fields.
    fn anchor(&self, v: &View<'_>) -> bool {
        let s = v.eco.stockpile();
        v.castle() && v.total(B::TownCenter) == 1 && v.done(B::Farm) >= 4 && v.count >= 22
            && s.food >= 160 && s.stone >= v.building_cost(B::TownCenter).stone
    }

    /// The first Castle is due and its stone is not there yet.
    pub fn first_castle(&self, v: &View<'_>) -> bool {
        v.castle() && v.can(B::Castle) && v.total(B::Castle) == 0 && v.count >= 88
            && v.towns.len() >= 3
            && v.eco.stockpile().stone < v.building_cost(B::Castle).stone
    }

    fn trade(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        saving: bool,
        dry: bool,
        farmless: bool,
    ) {
        use TradeResource as T;
        if v.done(B::Market) == 0 || !self.due("market", v.now, 2) {
            return;
        }
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        let p = v.eco.market_prices();
        let fee = if v.eco.has_researched(Tech::Guilds) { 115 } else { 130 };
        let quote = |price: u16| u32::from(price) * fee / 100;
        let (wood, food, stone) = (quote(p.wood), quote(p.food), quote(p.stone));
        let castle = v.castle();
        let hard = self.treeless(v);
        let town = v.building_cost(B::TownCenter);
        let trek = !self.grab.treks.is_empty();
        let next = if trek {
            town.wood
        } else {
            self.town.owed.map_or(0, |(k, _)| v.building_cost(k).wood)
        };
        let keep = if trek || v.towns.len() < 3 || self.grab.short_stone {
            town.stone
        } else {
            60
        };
        let click = !castle && saving && self.town.lack.1 > 0;
        let gold = s.gold.saturating_sub(self.town.purse);
        // Several hundred stone lay unused for ten minutes for want of the last two lots of it.
        // The King holds a Castle to its last stone.
        if self.first_castle(v) && !saving && !dry && gold > stone + 190 && s.wood >= 40
            && s.stone >= 300
        {
            return self.deal(v, o, T::Stone, true, 1);
        }

        if v.age == Age::Feudal && !v.studying(Tech::CastleAge) {
            let age = v.tech_cost(Tech::CastleAge);
            let short = v.total(B::Blacksmith) == 0
                && s.wood < v.building_cost(B::Blacksmith).wood;
            let need = age.gold + if short { wood } else { 0 };
            // Food is the bottleneck when the miners are paying for
            // all our lumber. Allow short postponement of the gold
            // budget if the new fields will otherwise never be sown.
            if !short && s.food < 375 && r[0] < v.count as u64 * 8
                && dry && s.wood < 60 && s.gold >= wood && r[2] >= 110
                && v.total(B::Farm) * 2 + 2 < v.count && wood < 222 {
                return self.deal(v, o, T::Wood, true, 1);
            }
            if (s.food >= age.food * 9 / 10 || short && r[1] < 45) && s.gold < need
                && s.stone >= keep + 100 && (s.gold + 95 < need || r[2] < 15)
            {
                return self.deal(v, o, T::Stone, false, 1);
            }
            if s.food >= age.food + 105 && s.gold < need {
                return self.deal(v, o, T::Food, false, 1);
            }
            if short && s.gold >= wood + 95 && (s.food >= age.food / 3 || r[1] < 45) {
                return self.deal(v, o, T::Wood, true, 1);
            }
        }

        // Maintain enough working capital for one item. Two hundred
        // wood permits a school even when a reseed falls due this turn.
        // The first new town pays back many times over. While it
        // is missing, exchange a surplus harvest for the wood to
        // start it, even if a remote lumber camp is still working.
        let second = (castle || v.studying(Tech::CastleAge))
            && v.total(B::TownCenter) == 1 && s.stone >= town.stone
            && v.count >= 21 && self.war.danger() < 3.;
        if second && s.wood < town.wood && r[1] < 235 && wood <= 215 {
            if gold >= wood && s.gold >= wood && s.wood + 50 < town.wood {
                return self.deal(v, o, T::Wood, true, 1);
            }
            if gold < wood && s.food >= if self.anchor(v) { 270 } else { 420 }
                && p.food >= 45 && r[0] >= 120
            {
                return self.deal(v, o, T::Food, false, 1);
            }
        }
        let target = if hard && v.towns.len() < 2 {
            town.wood
        } else if dry && v.towns.len() >= 2 && v.count >= 30 && v.age == Age::Castle
            && (v.total(B::Barracks) == 0 || v.total(B::Monastery) == 0 && v.can(B::Monastery))
            && v.total(B::Farm) >= 8
        {
            175
        } else if hard && v.count >= 43 && v.age == Age::Castle
            && v.done(B::SiegeWorkshop) + v.done(B::University) + v.done(B::Monastery) < 2
        {
            245
        } else if hard {
            125
        } else if dry && r[1] < 240 {
            116
        } else if dry && r[1] < 440 {
            69
        } else if r[1] < 270 {
            65
        } else {
            0
        };
        let goal = target.max(if r[1] < 240 { next } else { 0 });
        if s.wood < goal && !click && (!saving || s.wood < 60) {
            let essential = hard && (s.wood < 65 || v.towns.len() < 2)
                && self.town.purse == 0;
            let available = if essential { s.gold } else { gold };
            let guard = if essential || dry && s.wood < 115 { 0 } else { 55 };
            if available >= wood + guard {
                let lots = if available >= 3 * wood + 12 && s.wood + 100 < goal {
                    2
                } else {
                    1
                };
                return self.deal(v, o, T::Wood, true, lots);
            }
            if dry && s.stone >= keep + 100 && !self.grab.short_stone
                && (castle || r[1] < 40) && (p.stone >= 28 || s.stone > 450)
            {
                return self.deal(v, o, T::Stone, false, 1);
            }
            // Food grown with imported wood is expensive. A few
            // hundred food at the price floor barely pay for one tree.
            let buffer = if !castle || saving {
                1125
            } else if p.food > 60 && s.wood < 90 {
                455
            } else if p.food > 30 {
                710
            } else {
                1040
            };
            if dry && s.food > buffer && r[1] < 100 && available < wood {
                return self
                    .deal(
                        v,
                        o,
                        T::Food,
                        false,
                        if s.food > buffer + 200 { 3 } else { 1 },
                    );
            }
        }
        if v.age == Age::Feudal && !v.studying(Tech::CastleAge) && s.gold < 200 + wood
            && r[1] > 45
        {
            return;
        }

        // When the gold line is idle and the forest is gone, a low
        // price is better than letting a food surplus die in storage.
        if castle && s.food>710 && s.gold<82 && (r[2]<v.count as u64*3 || !self.doctrine.standard)
            && !saving && v.men.len()*2<v.count {
            return self.deal(v,o,T::Food,false,((s.food-345)/100).min(9));
        }
        let hungry = s.food < if !saving { 175 } else if castle { 865 } else { 800 };
        let plenty = if v.age == Age::Castle { 1100 } else { 500 };
        if (self.grab.short_stone || self.court.short) && gold >= stone + 20
            && stone < 330 && s.stone < keep
            && (!hard || s.wood >= town.wood || self.court.short)
        {
            self.deal(v, o, T::Stone, true, 1);
        } else if ((hungry && (food < 350 || gold > 900))
            || !saving && gold > plenty && s.food < 700 && food < 300
            || farmless && s.food < 600)
            && gold >= food + if hard { wood + 75 } else { 160 }
        {
            self.deal(v, o, T::Food, true, if gold > 900 { 2 } else { 1 });
        } else if s.stone >= (if s.wood < 130 || saving && castle { 620 } else { 1080 })
            && p.stone > 35 && s.gold < 900
        {
            self.deal(v, o, T::Stone, false, 2);
        } else if click && s.wood > 220 && p.wood > 25
            || castle && !dry && s.wood > 520 && s.gold < 150 && p.wood >= 38
            || s.wood > if castle || r[2] > 60 { 900 } else { 400 }
                && (p.wood > 25 || s.wood > 2500
                    || castle && s.wood > 1300 && s.gold < 110)
            || castle && saving && s.gold < self.town.purse && s.wood > 400
                && p.wood > 30
        {
            let lots = match s.wood {
                4001.. => 12,
                2501.. => 5,
                761.. => 3,
                _ => 1,
            };
            self.deal(v, o, T::Wood, false, lots);
        } else if saving && castle && self.town.purse > s.gold && s.food > 1150
            || !saving
                && (s.food > 1650 && s.gold < 500 || s.food > 2800
                    || s.food > 860 && (s.gold < 100 || s.wood < 100 && r[1] < 380)
                        && p.food > 25
                    || s.food > 570 && s.gold < 65 && v.count > 100 && p.food >= 26)
        {
            self.deal(v, o, T::Food, false, if s.food > 1450 { 3 } else { 1 });
        }
    }
}
