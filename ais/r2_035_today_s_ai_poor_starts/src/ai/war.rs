//! The host. It leaves when it is strong enough for the realm it goes to, stays on that realm until
//! nothing is left there that trains, and is fed by waves from home. Small raids at home are the
//! guard's work: the Brain would call the whole army back for each of them.
use super::{Mind, ground::near};
use aoe_ai::{
    Candidate, Reference,
    candidate::Decision,
    context::Context,
    geometry::{centroid, dist, nearest},
    play::combat::{CombatManager, march::Purpose},
    view::{Building, Tile, Unit},
};
use aoe_sdk::{
    BuildingKind as B, EntityId, Event, Order, TileCoord, UnitKind, UnitTask, Visibility, World,
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
struct Foe {
    owner: u16,
    worth: f64,
    seen: u64,
    rider: bool,
}

#[derive(Debug, Default)]
pub struct War {
    pub field: BTreeSet<u32>,
    victim: Option<u16>,
    target: Option<u32>,
    /// Best distance to the target so far, and since when it is the best.
    closest: Option<(u32, f64, u64)>,
    /// Realms that beat us: how strong we must be to come back, and until when.
    feared: BTreeMap<u16, (f64, u64)>,
    foes: BTreeMap<u32, Foe>,
    fallen: BTreeSet<u32>,
    seekers: BTreeMap<u32, u64>,
    swept: BTreeMap<Tile, u64>,
    /// Where the host stands, for the view.
    middle: Option<Tile>,
    /// Banks a bridge was begun from, or refused at, and until when they are left alone.
    fords: BTreeMap<Tile, u64>,
    pub rams: u32,
    pub spears: usize,
    pub riders_seen: usize,
    launches: u32,
    retreats: u32,
    kills: u32,
    losses: u32,
    mood: &'static str,
}

impl War {
    pub fn describe(&self) -> String {
        format!(
            "host {} on {:?} {} launches {} retreats {} kills {} losses {} foes {}",
            self.field.len(),
            self.victim,
            self.mood,
            self.launches,
            self.retreats,
            self.kills,
            self.losses,
            self.foes.len()
        )
    }

    pub fn learn(&mut self, events: &[Event]) {
        for event in events {
            if let Event::UnitDied { id, mine, .. } = event {
                self.fallen.insert(id.0);
                if *mine {
                    self.losses += 1;
                } else {
                    self.kills += 1;
                }
            }
        }
    }

    /// An army stands ready and nobody is known.
    pub fn blind(&self) -> bool {
        matches!(self.mood, "searching" | "looking")
    }

    /// Where the view goes now, two seconds each: the host, the lone seekers and the Scout in
    /// turn, and home every third time. None leaves it to the Brain.
    pub fn look(&self, world: &World, home: Tile, raided: bool) -> Option<Tile> {
        let turn = world.tick() / (2 * u64::from(world.tick_hz()));
        if world.seconds() < 100 {
            return None;
        }
        let units = world.my_units(None);
        let place = |id: u32| {
            units.iter().find(|u| u.id().0 == id).map(|u| (u.tile().x, u.tile().y))
        };
        let mut eyes: Vec<Tile> = self.seekers.keys().filter_map(|id| place(*id)).collect();
        if !self.field.is_empty() && !self.blind() {
            eyes.extend(self.middle);
        } else {
            eyes.extend(
                units.iter().filter(|u| u.state.can_auto_scout).take(5).map(|u| (u.tile().x, u.tile().y)),
            );
        }
        eyes.retain(|e| !near(*e, home, 40));
        let homeward = turn.is_multiple_of(3) || (raided && turn.is_multiple_of(2));
        if eyes.is_empty() || homeward || (raided && self.field.is_empty()) {
            return Some(home);
        }
        Some(eyes[turn as usize % eyes.len()])
    }

    /// The army of one realm, or of the strongest, as far as it was seen in the last four minutes.
    fn strength(&self, owner: Option<u16>) -> f64 {
        let mut sums: BTreeMap<u16, f64> = BTreeMap::new();
        for f in self.foes.values() {
            *sums.entry(f.owner).or_default() += f.worth;
        }
        match owner {
            Some(o) => sums.get(&o).copied().unwrap_or(0.0),
            None => sums.into_values().fold(0.0, f64::max),
        }
    }
}

fn rider(kind: UnitKind) -> bool {
    rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5
}

fn worth(kind: UnitKind) -> f64 {
    let p = rules::unit_profile(kind);
    let c = rules::unit_cost(kind);
    let price = f64::from(c.food + c.wood + c.gold);
    if price == 0.0 {
        return 1.0;
    }
    price / 70.0 * if p.siege { 0.3 } else if price > 90.0 && rider(kind) { 1.8 } else { 1.0 }
}

fn force<'a>(units: impl IntoIterator<Item = &'a Unit>) -> f64 {
    units.into_iter().map(|u| worth(u.kind) * (0.3 + 0.7 * f64::from(u.health()))).sum()
}

fn siege(ctx: &Context<'_>, kind: UnitKind) -> bool {
    let p = ctx.unit_profile(kind);
    p.siege || rules::unit_building_bonus(kind, B::TownCenter) >= 60
}

fn trains(kind: B) -> bool {
    matches!(
        kind,
        B::TownCenter
            | B::Barracks
            | B::ArcheryRange
            | B::Stable
            | B::SiegeWorkshop
            | B::Castle
            | B::Dock
            | B::Monastery
            | B::Market
            | B::Wonder
    )
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

/// Before anybody else decides: who is alive, who was seen, and the Brain's own list of the host.
pub fn begin(ctx: &mut Context<'_>, mind: &mut Mind) {
    let war = &mut mind.war;
    let tick = ctx.tick;
    let hz = ctx.hz();
    for e in ctx.enemies.iter().filter(|e| e.alive && e.military && e.kind != UnitKind::Scout) {
        let foe =
            Foe { owner: e.owner, worth: worth(e.kind), seen: tick, rider: rider(e.kind) };
        war.foes.insert(e.id, foe);
    }
    let fallen = std::mem::take(&mut war.fallen);
    war.foes.retain(|id, f| tick < f.seen + 240 * hz && !fallen.contains(id));
    war.feared.retain(|_, (_, until)| *until > tick);
    war.swept.retain(|_, until| *until > tick);
    war.riders_seen = war.foes.values().filter(|f| f.rider).count();
    let alive: BTreeSet<u32> = ctx.army.iter().filter(|u| u.alive).map(|u| u.id).collect();
    war.field.retain(|id| alive.contains(id));
    war.seekers.retain(|id, _| alive.contains(id));
    war.rams = ctx.army.iter().filter(|u| siege(ctx, u.kind)).count() as u32;
    war.spears = ctx
        .army
        .iter()
        .filter(|u| ctx.unit_profile(u.kind).line == UnitKind::Spearman)
        .count();
    war.fords.retain(|_, until| *until > tick);
    ctx.board.attacking = !war.field.is_empty() || !war.seekers.is_empty();
    ctx.board.attack_members = war.field.iter().chain(war.seekers.keys()).copied().collect();
    ctx.board.attack_target = war.target.filter(|_| !war.field.is_empty());
}

/// Whether the raid at `goal` is worth the host's way back.
pub fn come_home(ctx: &mut Context<'_>, mind: &mut Mind, field: &[Unit], goal: Tile) -> bool {
    let raiders: Vec<&Unit> =
        ctx.enemies.iter().filter(|e| e.alive && e.military && near(e.tile(), goal, 26)).collect();
    let danger = force(raiders);
    let guard = force(
        ctx.army.iter().filter(|u| !mind.war.field.contains(&u.id) && near(u.tile(), goal, 60)),
    );
    let tiles: Vec<Tile> = field.iter().map(Unit::tile).collect();
    let far = centroid(&tiles).map_or(0.0, |m| dist(m, goal));
    let needed = danger > guard * 1.2 + 6.0 && (far < 70.0 || (danger > 16.0 && far < 160.0));
    if needed {
        mind.war.field.clear();
        mind.war.target = None;
        mind.war.mood = "called home";
    }
    needed
}

fn mean(units: &[Unit]) -> Tile {
    let tiles: Vec<Tile> = units.iter().map(Unit::tile).collect();
    let middle = centroid(&tiles).unwrap_or_default();
    nearest(units, middle, Unit::tile).map_or(middle, Unit::tile)
}

pub fn campaign(ctx: &mut Context<'_>, mind: &mut Mind, army: &[Unit]) -> Decision {
    let Some(home) = ctx.home else { return Ok(()) };
    muster(ctx, mind, army, home);
    let war = &mut mind.war;
    let field: Vec<Unit> =
        ctx.army.iter().filter(|u| u.alive && war.field.contains(&u.id)).cloned().collect();
    if field.is_empty() {
        war.middle = None;
        // Nobody marches into the blue: a few go and look, the army stays at home until then.
        if army.len() >= 10 || !war.seekers.is_empty() {
            if ctx.enemy_buildings().iter().any(|b| b.hp > 0 && trains(b.kind)) {
                war.seekers.clear();
            } else {
                war.mood = "looking";
                return seek(ctx, war, army);
            }
        }
        return Ok(());
    }
    let (tick, hz) = (ctx.tick, ctx.hz());
    // The body: whoever stands with most of the others, not the mean of a long column.
    let middle = {
        let all = mean(&field);
        let body: Vec<Unit> = field.iter().filter(|u| near(u.tile(), all, 24)).cloned().collect();
        if body.is_empty() { all } else { mean(&body) }
    };
    let close: Vec<Unit> =
        ctx.enemies.iter().filter(|e| e.alive && near(e.tile(), middle, 20)).cloned().collect();
    let theirs = force(close.iter().filter(|e| e.military));
    let ours = force(field.iter().filter(|u| near(u.tile(), middle, 24)));
    if field.len() < 6 || (theirs > 8.0 && ours < theirs * 0.75) {
        eprintln!("{}s retreat: {ours:.0} against {theirs:.0}", mind.seconds);
        let hitter = close.iter().find(|e| e.military).map(|e| e.owner).or(war.victim);
        if let Some(owner) = hitter {
            war.feared.insert(owner, ((theirs * 1.5).max(60.0), tick + 420 * hz));
        }
        war.field.clear();
        war.victim = None;
        war.target = None;
        war.retreats += 1;
        war.mood = "beaten";
        ctx.board.attacking = false;
        ctx.board.attack_members.clear();
        return Reference.march(ctx, &field, middle, home, Purpose::Recall);
    }
    war.middle = Some(middle);
    CombatManager::default().engage(ctx, &field, &close)?;

    let Some(target) = choose(ctx, war, middle, home) else {
        war.target = None;
        // Known but behind water: to the bank, and a bridge. Unknown: the seekers go, the host waits.
        if let Some(at) = beyond(ctx, middle) {
            war.mood = "at the water";
            ford(ctx, war, middle, at)?;
            return match ctx.land_frontier(middle, at) {
                Some(bank) if !near(bank, middle, 8) => {
                    Reference.march(ctx, &field, middle, bank, Purpose::Attack)
                }
                _ => Ok(()),
            };
        }
        war.mood = "searching";
        return seek(ctx, war, &field);
    };
    // Somebody is known again: the seekers come back to the host.
    let back: Vec<u32> = std::mem::take(&mut war.seekers).into_keys().collect();
    war.field.extend(back);
    war.target = Some(target.id);
    ctx.board.attack_target = Some(target.id);
    let at = target.center();
    let way = dist(middle, at);
    // Walking to and fro at a river is movement, not progress.
    let since = match war.closest {
        Some((id, best, since)) if id == target.id && way > best - 3.0 && close.is_empty() => since,
        _ => {
            war.closest = Some((target.id, way, tick));
            tick
        }
    };
    let patience = if way < 16.0 { 240 } else { 110 };
    if tick > since + patience * hz {
        eprintln!("{}s stalled {way:.0} tiles from {:?} at {at:?}", mind.seconds, target.kind);
        ctx.board.cool(&format!("target:{}", target.id), tick, 240 * hz);
        war.feared.insert(target.owner, (0.0, tick + 240 * hz));
        war.closest = None;
        war.victim = None;
        war.target = None;
        return Ok(());
    }

    if target.visible && way < 26.0 {
        war.mood = "siege";
        strike(ctx, &field, &target, theirs > 3.0)?;
        let late: Vec<Unit> =
            field.iter().filter(|u| dist(u.tile(), at) > 24.0).cloned().collect();
        return Reference.march(ctx, &late, middle, middle, Purpose::Attack);
    }
    war.mood = "marching";
    let goal = CombatManager::default().approach(ctx, &target, middle);
    // The head waits for the body: a column arrives one by one and dies one by one.
    let behind = field.iter().filter(|u| dist(u.tile(), at) > way + 22.0).count();
    let walkers: Vec<Unit> = if behind * 3 > field.len() {
        field.iter().filter(|u| dist(u.tile(), at) > way - 4.0).cloned().collect()
    } else {
        field.clone()
    };
    Reference.march(ctx, &walkers, middle, goal, Purpose::Attack)
}

/// Launch, or send the next wave. The town never stands empty.
fn muster(ctx: &mut Context<'_>, mind: &mut Mind, army: &[Unit], home: Tile) {
    let war = &mut mind.war;
    let idle: Vec<Unit> = army
        .iter()
        .filter(|u| {
            u.alive
                && !war.field.contains(&u.id)
                && !war.seekers.contains_key(&u.id)
                && ctx.centers.iter().chain([&home]).any(|c| near(u.tile(), *c, 45))
        })
        .cloned()
        .collect();
    let raided = ctx.board.raid_until > ctx.tick as i64;
    if raided || idle.len() < 14 {
        return;
    }
    let mut ready = CombatManager::default().assembled(ctx, &idle);
    let guard = if war.field.is_empty() { (ready.len() / 9).max(3) } else { (war.field.len() / 7).clamp(5, 30) };
    if ready.len() < 14 + guard {
        return;
    }
    // Rams first, then the healthy; the rest keeps the gate.
    ready.sort_by_key(|u| (!siege(ctx, u.kind), u.hp * 2 < u.max_hp, u.id));
    ready.truncate(ready.len() - guard);
    let strong = force(&ready);
    if !war.field.is_empty() {
        war.field.extend(ready.iter().map(|u| u.id));
        return;
    }
    let breakers = ready.iter().filter(|u| siege(ctx, u.kind)).count() * 5
        + ready.iter().filter(|u| rider(u.kind)).count();
    let next = choose(ctx, war, home, home);
    let victim = next.as_ref().map(|b| b.owner);
    if victim.is_none() {
        if let Some(at) = beyond(ctx, home) {
            let _ = ford(ctx, war, home, at);
        }
        return;
    }
    let foe = victim.map_or(0.0, |v| {
        war.strength(Some(v)).max(war.feared.get(&v).map_or(0.0, |f| f.0))
    });
    // Whoever shows no army is taken before he has one.
    // Before the Castle Age an army not seen is only one not found yet.
    let bare = ctx.castle() && foe < 6.0 && war.strength(None) < 12.0;
    let need = match (bare, ctx.castle() && breakers >= 10) {
        (true, _) => 24.0,
        (_, true) => 38.0,
        _ => 75.0,
    };
    if strong < need || strong < foe * 1.2 || war.strength(None) > strong * 1.8 {
        return;
    }
    war.field = ready.iter().map(|u| u.id).collect();
    war.victim = victim;
    war.launches += 1;
    war.closest = None;
    eprintln!("{}s host of {} marches at {victim:?}", mind.seconds, ready.len());
}

/// The next building to break: the victim's, what trains before what does not, the near first.
fn choose(ctx: &mut Context<'_>, war: &mut War, from: Tile, home: Tile) -> Option<Building> {
    let known: Vec<Building> = ctx
        .enemy_buildings()
        .iter()
        .filter(|b| {
            b.hp > 0
                && !harmless(b.kind)
                && !ctx.board.cooling(&format!("target:{}", b.id), ctx.tick)
        })
        .cloned()
        .collect();
    let alive = |o: u16| known.iter().any(|b| b.owner == o && trains(b.kind));
    if war.victim.is_some_and(|v| !alive(v)) {
        war.victim = None;
    }
    let mut spots: Vec<(i64, usize)> = known
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let mut score = dist(b.center(), from) + 0.2 * dist(b.center(), home);
            score += match b.kind {
                B::TownCenter => -20.0,
                B::Castle => 25.0,
                B::Dock => 25.0,
                k if trains(k) => -6.0,
                _ => 160.0,
            };
            if war.victim.is_some_and(|v| v != b.owner) {
                score += 220.0;
            }
            if let Some((bar, _)) = war.feared.get(&b.owner) {
                score += 120.0 + bar.min(100.0);
            }
            if war.victim.is_none() {
                score += (0.4 * war.strength(Some(b.owner))).min(80.0);
            }
            if war.target == Some(b.id) {
                score -= 14.0;
            }
            ((score * 10.0) as i64, i)
        })
        .collect();
    spots.sort_unstable();
    for (_, i) in spots.into_iter().take(5) {
        let b = &known[i];
        if war.target == Some(b.id)
            || !ctx.knows_land(from)
            || !ctx.knows_land(b.center())
            || ctx.land_access(from, b.center()).unwrap_or(true)
        {
            war.victim.get_or_insert(b.owner);
            return Some(b.clone());
        }
    }
    None
}

/// The nearest enemy that trains and that nobody can walk to.
fn beyond(ctx: &mut Context<'_>, from: Tile) -> Option<Tile> {
    ctx.enemy_buildings()
        .iter()
        .filter(|b| b.hp > 0 && trains(b.kind) && b.kind != B::Dock)
        .map(|b| b.center())
        .min_by_key(|t| ((dist(*t, from) * 10.0) as i64, *t))
}

/// Ground a soldier can be sent to: a tile with a tree or water on it is refused.
fn footing(ctx: &Context<'_>, at: Tile) -> Option<Tile> {
    let (w, h) = ctx.world.map_size();
    for r in 0..6 {
        for d in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)] {
            let t = ((at.0 + d.0 * r).clamp(2, w - 3), (at.1 + d.1 * r).clamp(2, h - 3));
            if ctx.world.passable(t) == Some(true) && !ctx.board.bad_moves.contains(&t) {
                return Some(t);
            }
        }
    }
    None
}

/// A bridge from the bank near `from` toward `goal`, and hands for the one that was begun.
pub fn ford(ctx: &mut Context<'_>, war: &mut War, from: Tile, goal: Tile) -> Decision {
    if ctx.board.cooling("ford", ctx.tick) {
        return Ok(());
    }
    let hz = ctx.hz();
    ctx.board.cool("ford", ctx.tick, 14 * hz);
    let open = ctx.buildings.iter().find(|b| b.kind == B::Bridge && !b.complete).map(|b| (b.id, b.center()));
    let mut spans = Vec::new();
    if open.is_none() {
        let bank = ctx.land_frontier(from, goal).unwrap_or(from);
        for start in [bank, from] {
            for aim in [goal, (goal.0, start.1), (start.0, goal.1)] {
                spans.extend(ctx.world.find_bridge_site(start, aim));
            }
        }
        spans.retain(|(a, _)| !war.fords.contains_key(a));
    }
    let Some(at) = open.map(|o| o.1).or_else(|| spans.first().map(|s| s.0)) else {
        return Ok(());
    };
    let mut hands: Vec<(i64, u32, Tile)> = ctx
        .villagers
        .iter()
        .filter(|v| {
            !ctx.busy.contains(&v.id)
                && !ctx.board.builders.contains_key(&v.id)
                && !matches!(v.task, UnitTask::Building | UnitTask::Seeding)
        })
        .map(|v| ((dist(v.tile(), at) * 10.0) as i64, v.id, v.tile()))
        .collect();
    hands.sort_unstable();
    let Some(first) = hands.first().map(|h| h.2) else { return Ok(()) };
    if open.is_none() && ctx.land_access(first, at) == Some(false) {
        war.fords.insert(at, ctx.tick + 240 * hz);
        return Ok(());
    }
    let builders: Vec<EntityId> = hands.iter().take(5).map(|h| EntityId(h.1)).collect();
    ctx.busy.extend(builders.iter().map(|b| b.0));
    if let Some((id, _)) = open {
        if !ctx.board.cooling("span", ctx.tick) {
            ctx.board.cool("span", ctx.tick, 80 * hz);
            ctx.order_or_stop("span", Order::Construct { builders, building: EntityId(id) })?;
        }
    } else if let Some((a, b)) = spans.first().copied() {
        war.fords.insert(a, ctx.tick + 240 * hz);
        eprintln!("bridge from {a:?} to {b:?}");
        let order = Order::BuildBridge {
            builders,
            from: TileCoord::new(a.0, a.1),
            to: TileCoord::new(b.0, b.1),
        };
        ctx.order_or_stop("ford", order)?;
    }
    Ok(())
}

/// Everybody free strikes the building; rams strike it whatever happens around them.
fn strike(ctx: &mut Context<'_>, field: &[Unit], target: &Building, fighting: bool) -> Decision {
    let mut hands = Vec::new();
    let mut rams = Vec::new();
    for u in field {
        if u.attack_target == Some(target.id)
            || ctx.busy.contains(&u.id)
            || dist(u.tile(), target.center()) > 26.0
            || ctx.board.cooling(&format!("attack:{}:{}", u.id, target.id), ctx.tick)
        {
            continue;
        }
        if siege(ctx, u.kind) {
            rams.push(EntityId(u.id));
        } else if u.attack_target.is_none() && !(fighting && !u.idle) {
            hands.push(EntityId(u.id));
        }
    }
    for (name, units) in [("rams", rams), ("raze", hands)] {
        let key = format!("{name}:{}", target.id);
        if units.is_empty() || ctx.board.cooling(&key, ctx.tick) {
            continue;
        }
        ctx.board.cool(&key, ctx.tick, 3 * ctx.hz());
        for part in units.chunks(60) {
            ctx.order_or_stop(
                "raze",
                Order::AttackSelection { units: part.to_vec(), target: EntityId(target.id) },
            )?;
            ctx.busy.extend(part.iter().map(|id| id.0));
        }
    }
    Ok(())
}

/// Nobody is known: eight soldiers walk alone to country nobody has seen.
fn seek(ctx: &mut Context<'_>, war: &mut War, field: &[Unit]) -> Decision {
    let wanted = (field.len() / 5).min(8);
    for u in field {
        if war.seekers.len() >= wanted {
            break;
        }
        if !siege(ctx, u.kind) {
            war.seekers.entry(u.id).or_insert(0);
        }
    }
    let (w, h) = ctx.world.map_size();
    let step = (w.max(h) / 22).max(10);
    let (tick, hz) = (ctx.tick, ctx.hz());
    // Country nobody has seen and nobody can walk to: a bridge toward one such place after another.
    if field.len() >= 14 && !ctx.board.cooling("ford", tick)
        && let Some(home) = ctx.home
    {
        let mut dark: Vec<Tile> = Vec::new();
        for y in (step / 2..h).step_by(step as usize) {
            for x in (step / 2..w).step_by(step as usize) {
                if ctx.world.visibility((x, y)) == Visibility::Unexplored {
                    dark.push((x, y));
                }
            }
        }
        if !dark.is_empty() {
            let goal = dark[(tick / (14 * hz)) as usize * 7 % dark.len()];
            ford(ctx, war, home, goal)?;
        }
    }
    let ids: Vec<(u32, u64)> = war.seekers.iter().map(|(id, until)| (*id, *until)).collect();
    let mut sent = 0;
    for (id, until) in ids {
        let Some(from) = ctx.army.iter().find(|u| u.id == id).map(Unit::tile) else { continue };
        let resting = ctx.army.iter().any(|u| u.id == id && u.idle);
        // Where the view is not, no way is known: his turn comes when it visits him.
        if tick < until && !resting || sent >= 2 || !ctx.knows_land(from) {
            continue;
        }
        let mut spots: Vec<(i64, Tile)> = Vec::new();
        for y in (step / 2..h).step_by(step as usize) {
            for x in (step / 2..w).step_by(step as usize) {
                if war.swept.contains_key(&(x, y)) {
                    continue;
                }
                let fog = match ctx.world.visibility((x, y)) {
                    Visibility::Unexplored => 0,
                    Visibility::Explored => 160,
                    Visibility::Visible => 900,
                };
                spots.push((fog + dist((x, y), from) as i64, (x, y)));
            }
        }
        spots.sort_unstable();
        let Some((_, spot)) = spots.first().copied() else { continue };
        war.swept.insert(spot, tick + 400 * hz);
        let straight = footing(ctx, spot).filter(|t| ctx.land_access(from, *t) == Some(true));
        let edge = if straight.is_none() { ctx.land_frontier(from, spot) } else { None };
        // At the last bank before country nobody has seen: a bridge, and the next place.
        if edge.is_some_and(|e| near(e, from, 5)) && field.len() >= 14 {
            ford(ctx, war, from, spot)?;
        }
        let Some(to) = straight.or_else(|| {
            edge.and_then(|e| footing(ctx, e)).filter(|e| !near(*e, from, 3))
        }) else {
            continue;
        };
        war.seekers.insert(id, tick + 60 * hz);
        sent += 1;
        ctx.order_or_stop("seek", Order::Move { unit: EntityId(id), to: TileCoord::new(to.0, to.1) })?;
    }
    Ok(())
}
