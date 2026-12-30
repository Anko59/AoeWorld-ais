//! The first war is a small one. A realm that has just reached the Castle Age keeps under ten
//! soldiers, and whoever takes such a kingdom before minute 40 doubles his own. `foray` names that
//! neighbour, `muster` (war.rs) sends one company as soon as it can carry his town.
//! `exile` is the way out of barren land: with idle hands and no trees left, the wood of a town
//! is bought and held back until a crew can found it where something grows.
use super::{Ai, FOE, Out, View, gap, near};
use aoe_sdk::{BuildingKind as B, PlayerId, TileCoord};
use std::collections::BTreeMap;

/// The most a victim may lie from our nearest town.
const REACH: f64 = 150.0;

#[derive(Default)]
pub struct Foray {
    /// The neighbour whose town is worth a march, and the town.
    pub goal: Option<(PlayerId, TileCoord)>,
    pub tried: u32,
    pub last: u64,
    /// Wood is being gathered for a town away from here.
    pub exile: bool,
    since: Option<u64>,
    rest: u64,
    held: u32,
}

impl Ai {
    pub fn foray(&mut self, v: &View<'_>) {
        if !v.castle() || v.now < 1300 || self.foray.tried >= 3 {
            self.foray.goal = None;
            return;
        }
        if !self.due("foray", v.now, 8) {
            return;
        }
        // Each rival by his nearest town; a Castle there is no work for swords alone.
        let mut seats: BTreeMap<PlayerId, (f64, TileCoord)> = BTreeMap::new();
        for (id, k) in &self.known {
            if k.kind != B::TownCenter || self.banned(FOE, u64::from(id.0)) {
                continue;
            }
            let at = k.at();
            let walk = gap(v.hold(at), at) - if k.royal { 25.0 } else { 0.0 }
                - if k.weak { 30.0 } else { 0.0 };
            if walk > REACH
                || self.known.values().any(|c| c.kind == B::Castle && near(c.at(), at, 16))
            {
                continue;
            }
            let entry = seats.entry(k.owner).or_insert((walk, at));
            if walk < entry.0 {
                *entry = (walk, at);
            }
        }
        let mut ranked: Vec<(f64, PlayerId, TileCoord)> = seats
            .into_iter()
            .filter(|(p, _)| !self.war.afraid(*p))
            .map(|(p, (walk, at))| (walk + 4.0 * self.war.force_of(p), p, at))
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        self.foray.goal =
            ranked.into_iter().take(4).find(|x| v.approach(x.2)).map(|x| (x.1, x.2));
    }

    /// Whether the first company is still being raised.
    pub fn raising(&self, v: &View<'_>) -> bool {
        self.foray.goal.is_some() && self.foray.tried == 0 && self.war.first() && v.count >= 44
            && v.now < 2700
    }

    /// Decides whether the land is spent and another place is known. Holds wood and one lot of gold.
    pub fn exile(&mut self, v: &View<'_>, o: &mut Out<'_>, idle: usize, quiet: bool) {
        let town = v.building_cost(B::TownCenter);
        let founded = v.total(B::TownCenter);
        let stuck = v.castle() && self.treeless(v) && quiet && v.count >= 40
            && idle >= 8 && idle * 9 >= v.count && (1..5).contains(&founded);
        if stuck {
            self.foray.since.get_or_insert(v.now);
        } else if !self.foray.exile {
            self.foray.since = None;
        }
        self.foray.held = 0;
        if self.foray.exile {
            let start = self.foray.since.unwrap_or(v.now);
            if !quiet || v.now > start + 420 || founded > v.towns.len() || founded >= 5 {
                self.foray.exile = false;
                self.foray.since = None;
                self.foray.rest = v.now + 150;
            }
        } else if v.now >= self.foray.rest
            && self.foray.since.is_some_and(|t| v.now >= t + 20)
            && self.due("exile", v.now, 16)
            && (!self.grab.treks.is_empty() || self.homestead(v).is_some())
        {
            eprintln!("{}s exile: {idle} of {} idle, {founded} towns", v.now, v.count);
            self.foray.exile = true;
            self.foray.since = Some(v.now);
        }
        if self.foray.exile {
            let short = v.eco.stockpile().wood < town.wood;
            self.foray.held = o.bank.wood.min(town.wood);
            o.bank.wood -= self.foray.held;
            if short {
                let price = u32::from(v.eco.market_prices().wood) * 13 / 10;
                o.bank.gold = o.bank.gold.saturating_sub(price);
            }
        }
    }

    /// The settlers get what was held for them.
    pub fn release(&mut self, o: &mut Out<'_>) {
        o.bank.wood += std::mem::take(&mut self.foray.held);
    }
}
