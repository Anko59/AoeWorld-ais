//! A General's orders are addressed to the officer alone. His squads retain
//! their own shared routes, membership and combat orders between decisions.
use super::*;
use aoe_sdk::Building;

#[derive(Default)]
pub(super) struct Command {
    pub(super) front: Host,
    deployed: bool,
    last: Option<(TileCoord, Option<EntityId>, u64)>,
    check: u64,
    mix_after: u64,
}

impl Ai {
    // At most one General uses the central yards. Others either operate
    // independently or wait near the town as its first line of defence.
    pub(crate) fn commission_officers(&mut self, turn: &mut Turn<'_>, buildings: &[Building],
        home: TileCoord, soldiers: usize, workers: usize, saving: bool) {
        let generals = turn.world.my_units(Some(UnitKind::General));
        self.war.officers.retain(|id, _| generals.iter().any(|g| g.id()==*id && g.alive()));
        let mut waiting = 0;
        self.war.depot = generals.iter().filter(|g| {
            g.alive() && near(home,g.tile(),40)
                && !self.war.officers.get(&g.id()).is_some_and(|o| o.deployed)
        }).filter_map(|g| {
            let a = g.general()?;
            waiting += 1;
            let offices = a.squads.iter().flatten().count();
            (a.army_size < 110 && !(offices == 10 && a.army_size >= 86))
                .then_some((g.id(),a.army_size))
        }).min_by_key(|(id,n)| (*n,*id)).map(|(id,_)| id);
        self.recruiting = self.war.depot.is_some();
        let limit = if workers < 74 { 1 } else if workers < 110 { 2 } else { 6 };
        if self.recruiting || saving || waiting >= 2 || generals.len() >= limit
            || buildings.iter().any(|b| b.state.queued_units().any(|k| k==UnitKind::General))
            || (self.home_hit + 25 * turn.hz > turn.now && soldiers < 18) { return; }
        let Some(castle) = buildings.iter().filter(|b| b.kind()==B::Castle && b.complete())
            .min_by_key(|b| distance_squared(b.center(), home)) else { return };
        let cost = turn.unit_cost(UnitKind::General);
        if soldiers < 8 && !turn.has(cost) { return; }
        self.commission = true;
        if castle.idle() && turn.pay(cost) {
            self.send(turn, Order::Train {building:castle.id(), kind:UnitKind::General}, Ask::Other("commission"));
            eprintln!("{}s commissioning for {:?}",turn.world.seconds(), cost);
        } else {
            // Reserve gold immediately. Villagers have first call on food
            // until the population can quickly replenish the officer's pay.
            turn.bank.gold = turn.bank.gold.saturating_sub(cost.gold);
            if workers >= 70 || turn.bank.food > cost.food / 2 {
                turn.bank.food = turn.bank.food.saturating_sub(cost.food);
            }
        }
    }

    pub(super) fn direct(&mut self, turn: &mut Turn<'_>, home: TileCoord,
        armies: BTreeMap<EntityId, Vec<Unit>>, alarm: Option<(f64,TileCoord,u64)>) {
        let world = turn.world;
        let generals = world.my_units(Some(UnitKind::General));
        if generals.is_empty() { return; }
        let relief = alarm.and_then(|(power, at, _)| generals.iter()
            .filter(|g| g.general().is_some_and(|a| a.army_size >= 6))
            .filter(|g| near(g.tile(),home,55) || (power > 22.0 && near(g.tile(),home,115)))
            .min_by_key(|g| (distance_squared(g.tile(), at), g.id())).map(Unit::id));
        let report = self.due("officers",turn.now,120*turn.hz);
        for g in generals {
            let Some(a) = g.general() else { continue };
            let id = g.id();
            let troops = armies.get(&id).map_or(&[][..], Vec::as_slice);
            let mut cmd = self.war.officers.remove(&id).unwrap_or_default();
            let n = usize::from(a.army_size);
            let at = if troops.is_empty() { g.tile() } else { mean(troops) };
            let depot = Some(id)==self.war.depot;
            if report {
                eprintln!("{}s {:?} {:?} at {:?}, {} led {} queued {:?}, depot {} target {:?}",
                    world.seconds(),id,a.state,at,troops.len(),a.queued,a.counts,depot,cmd.front.target);
            }
            if turn.now >= cmd.mix_after {
                cmd.mix_after = turn.now + 5*turn.hz;
                let [foot, bow, heavy, siege, light] = a.counts.map(usize::from);
                let stock = world.economy().unwrap().stockpile();
                let hungry = stock.food < 165 && n >= 8;
                let poor = stock.wood < 100 && n >= 10;
                let cavalry = self.riders.unwrap_or(false);
                let scarce = stock.gold < 125;
                // Nonzero sliders can drain all the queues of that building.
                // Gate whole roles when over quota or the economy needs wood.
                let mix = [
                    if hungry || foot > (n/5+4) { 0 } else { 16 },
                    if poor || (cavalry && bow > n/2+5 && !hungry) { 0 } else { 35 },
                    if hungry || !cavalry { 0 } else { 33 },
                    if poor || siege >= (2+n/22).min(5) { 0 } else { 9 },
                    if hungry || (!scarce && light > heavy/3+3) { 0 } else if scarce { 45 } else { 9 },
                ];
                let enabled = depot && mix != [0;5] && (!self.saving_age || alarm.is_some());
                if enabled && a.mix != mix {
                    self.send(turn,Order::GeneralMix {unit:id,mix},Ask::Other("mix"));
                }
                if a.training != enabled {
                    self.send(turn,Order::GeneralTrain {unit:id,enabled},Ask::Other("recruit"));
                }
            }
            if turn.now >= cmd.check {
                cmd.check = turn.now + 2*turn.hz;
                let fighting = troops.iter().filter(|u| u.state.attack_target.is_some()).count();
                let others: Vec<_> = self.war.officers.values().filter_map(|o| o.front.victim)
                    .chain(self.war.hosts.iter().filter_map(|h|h.victim)).collect();
                if n < 10 && cmd.deployed {
                    cmd.deployed = false;
                    cmd.front = Host::default();
                }
                cmd.front.place = Some(at);
                let need = 38 + 14*self.war.raised.min(3);
                let next = self.next_victim(turn,at,home,&others);
                let threshold = need.max((self.foe_strength(next)*0.68) as usize).min(90);
                if !cmd.deployed && next.is_some() && alarm.is_none()
                    && (n >= threshold && (a.counts[3]>=2 || n>=threshold+13) || n>=86) {
                    self.war.raised += 1;
                    cmd.deployed = true;
                    cmd.front.victim = next;
                    cmd.front.heart = turn.now;
                    cmd.last = None;
                    eprintln!("{}s General {:?} leads {:?} against {:?}",world.seconds(), id, a.counts,next);
                }
                if let Some((_,post,_)) = alarm.filter(|_| relief==Some(id)) {
                    self.dispatch(turn,&mut cmd,id,post,None,true);
                } else if cmd.deployed {
                    self.keep_victim(turn, &mut cmd.front, &others, at, home);
                    if let Some((target,k)) = self.choose(&cmd.front,at,true) {
                        let spot = k.center();
                        let d = gap(at,spot) as i64;
                        if stuck(&mut cmd.front,turn,target,d,fighting>=4) {
                            self.bad_targets.insert(target,turn.now+180*turn.hz);
                            self.bridge(turn,at,spot);
                            cmd.last = None;
                        } else {
                            cmd.front.target = Some(target);
                            // An explicit focus sends even the General into melee.
                            // Use it only to finish a building once its guard is beaten.
                            let focus = (d <= 16 && fighting <= n/6 && world.building(target).is_some_and(|b|b.visible))
                                .then_some(target);
                            if fighting < n/3 || d > 30 {
                                self.dispatch(turn,&mut cmd,id,spot,focus,true);
                            }
                        }
                    } else if let Some((_,spot,_)) = self.war.prey.values()
                        .filter(|(who,_,_)| Some(*who)==cmd.front.victim || cmd.front.victim.is_none())
                        .min_by_key(|(_,p,_)|distance_squared(*p,at)).copied() {
                        self.dispatch(turn,&mut cmd,id,spot,None,true);
                    } else if cmd.last.is_none_or(|(p,_,t)|near(at,p,10) || turn.now>t+95*turn.hz)
                        && let Some(to) = self.unseen(turn,at) {
                        self.dispatch(turn,&mut cmd,id,to,None,true);
                    }
                } else if !near(g.tile(),home,31) || (n>0 && !near(at,home,35)) {
                    self.dispatch(turn,&mut cmd,id,home,None,false);
                }
            }
            self.war.officers.insert(id,cmd);
        }
    }

    fn dispatch(&mut self,turn:&mut Turn<'_>, cmd:&mut Command, id:EntityId, goal:TileCoord,
        focus:Option<EntityId>, fight:bool) {
        if let Some((p,last,t))=cmd.last {
            let elapsed = turn.now-t;
            if elapsed < 4*turn.hz || (near(p,goal,6) && last==focus && elapsed < 32*turn.hz) { return; }
        }
        cmd.last=Some((goal,focus,turn.now));
        if let Some(target)=focus {
            self.strike(turn,vec![id],target,true);
        } else {
            let to=self.standable(turn.world,goal);
            self.send(turn,Order::FormationMove {units:vec![id],formation:Formation::Line,
                to,queued:false,attack_move:fight},Ask::Goal(to));
        }
    }
}
