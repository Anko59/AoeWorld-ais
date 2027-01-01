//! What our own people do better than the ordinary realm, read from its rules
//! once in each age. Every line of soldiers is weighed against the ordinary
//! line of the same name, so a people without any gift plays the common plan.
//! Nothing here goes by the name of a civilisation.
use super::{Ai, NONE, Out, View};
use aoe_sdk::rules::{self, Civilisation, GatherSource, UnitProfile};
use aoe_sdk::{Age, BuildingKind as B, Order, ResourceKind as R, Stockpile, Tech, UnitKind as U};

pub struct People {
    read: Option<Age>,
    /// The line from the Stable that leads the army instead of swords: Knights
    /// at a good price.
    pub mount: Option<U>,
    /// The soldier of our Castles, when he is worth his price.
    pub guard: Option<U>,
    /// He is so much better than the others that the first Castle comes sooner.
    pub eager: bool,
    /// Work rates for food, wood, gold and stone; 1 is ordinary.
    pub rates: [f64; 4],
    /// The price of the Imperial Age against the ordinary one.
    pub imperial: f64,
}

impl Default for People {
    fn default() -> Self {
        Self { read: None, mount: None, guard: None, eager: false, rates: [1.; 4], imperial: 1. }
    }
}

fn sum(c: Stockpile) -> f64 {
    f64::from(c.food) + f64::from(c.wood) + f64::from(c.gold) + f64::from(c.stone)
}

/// Fighting value for the work that pays for him. Twice as good a man is worth
/// the root of two men in a battle of many; each needs a bed and time as well.
fn value(p: UnitProfile, gift: f64, cost: Stockpile, rates: [f64; 4]) -> f64 {
    let work = f64::from(cost.food) / rates[0]
        + f64::from(cost.wood) / rates[1]
        + f64::from(cost.gold) * 1.3 / rates[2]
        + f64::from(cost.stone) * 1.5 / rates[3]
        + 35.;
    (p.strength as f64 * (1. + 0.6 * gift)).sqrt() / work
}

/// The best man on foot or in the saddle that a building can send in the
/// Castle Age, with his line.
fn best(c: &Civilisation, techs: &[Tech], b: B, rates: [f64; 4], fit: impl Fn(U, UnitProfile) -> bool)
    -> Option<(f64, U, U)>
{
    c.training_options(b, Age::Castle, techs)
        .into_iter()
        .filter_map(|k| {
            let p = c.unit_profile(k).filter(|p| p.armed && !p.siege && !p.naval && fit(k, *p))?;
            let worth = value(p, c.unit_advantage(k, Age::Castle), c.unit_cost(k, techs), rates);
            // Whoever strikes from afar loses less than his health tells.
            Some((worth * if p.range >= 3 { 1.15 } else { 1. }, k, p.line))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
}

impl Ai {
    pub fn know_people(&mut self, v: &View<'_>) {
        if self.people.read == Some(v.age) {
            return;
        }
        self.people.read = Some(v.age);
        let Some(c) = v.w.civilisation() else {
            eprintln!("{}s an ordinary people", v.now);
            return;
        };
        let rate = |s| (f64::from(c.gather_multiplier(s)) / 10_000.).clamp(0.6, 1.6);
        let rates = [
            rate(GatherSource::Farm),
            rate(GatherSource::Resource(R::Wood)),
            rate(GatherSource::Resource(R::Gold)),
            rate(GatherSource::Resource(R::Stone)),
        ];
        let early = |age: Age| age <= Age::Castle;
        let techs: Vec<Tech> =
            c.technologies().iter().filter(|t| early(t.age)).map(|t| t.tech).collect();
        let foot = best(c, &techs, B::Barracks, rates, |_, p| p.range <= 2 && p.line != U::Spearman);
        let saddle = best(c, &techs, B::Stable, rates, |_, p| {
            // Elephants looked best by price and lost: slow, and too few in time.
            p.range <= 2 && p.line == U::Knight
        });
        let on_foot = foot.map_or(0., |x| x.0);
        // A tenth better at the least: small gifts do not turn a whole plan.
        self.people.mount = saddle.filter(|x| x.0 > on_foot * 1.1).map(|x| x.2);
        let lead = if self.people.mount.is_some() { saddle.map_or(0., |x| x.0) } else { on_foot };
        let guard = best(c, &techs, B::Castle, rates, |k, _| c.is_castle_unit(k))
            .filter(|x| x.0 >= lead * 0.97);
        self.people.guard = guard.map(|x| x.1);
        self.people.eager = guard.is_some_and(|x| x.0 >= lead * 1.07);
        self.people.rates = rates;
        self.people.imperial = (sum(c.tech_cost(Tech::ImperialAge, &techs))
            / sum(rules::tech_cost(Tech::ImperialAge)).max(1.))
        .clamp(0.5, 1.5);
        eprintln!(
            "{}s people {}: foot {foot:.3?} saddle {saddle:.3?} mount {:?} guard {guard:.3?} eager {} rates {rates:.2?} imperial {:.2}",
            v.now, c.id(), self.people.mount, self.people.eager, self.people.imperial
        );
    }

    /// Soldiers of the Castle, before the schools spend the gold.
    pub fn castle_guard(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if self.people.guard.is_none() || v.done(B::Castle) == 0
            || v.eco.free_population() < 2 || v.eco.state.food_upkeep_shortage
        {
            return;
        }
        // The rank in training now may be another than the one we weighed.
        let Some(c) = v.w.civilisation() else { return };
        let line = self.people.guard.and_then(|k| c.unit_profile(k)).map(|p| p.line);
        let Some(kind) = v.options(B::Castle).into_iter().find(|&k| {
            c.is_castle_unit(k) && c.unit_profile(k).map(|p| p.line) == line
        }) else { return };
        let cost = v.unit_cost(kind);
        for b in v.b.iter().filter(|b| b.kind() == B::Castle && b.complete() && b.idle()).take(4) {
            if o.busy.contains(&b.id()) || !o.pay(cost) {
                continue;
            }
            o.busy.insert(b.id());
            self.send(o, Order::Train { building: b.id(), kind }, "castle guard", NONE, 0);
        }
    }

    /// Fewer hands where each brings more, and those saved go to the fields.
    pub fn share_out(&self, wood: usize, gold: usize, stone: usize) -> (usize, usize, usize) {
        let r = self.people.rates;
        if r == [1.; 4] {
            return (wood, gold, stone);
        }
        let cut = |n: usize, k: usize| (n as f64 * (r[0] / r[k]).clamp(0.8, 1.25)).round() as usize;
        (cut(wood, 1), cut(gold, 2), cut(stone, 3))
    }
}
