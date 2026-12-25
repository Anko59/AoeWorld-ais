//! Relentless town growth: keep the home centre training, seed resource towns,
//! and let standing gather orders do the economic work.
use aoe_sdk::{BuildingKind, Event, Formation, Order, ResourceKind, TileCoord, UnitKind, World, distance_squared, program::{Orders, Player}, rules};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Ai { refused: Vec<TileCoord>, asked: BTreeMap<u64, TileCoord>, attack_at: u64 }
pub fn new() -> impl Player { Ai::default() }

impl Player for Ai {
 fn decide(&mut self, w: &World, events: &[Event], o: &mut Orders) {
  for e in events { if let Event::OrderResult{sequence,result}=e { if let Some(t)=self.asked.remove(sequence) { if *result!=aoe_sdk::CommandResult::Accepted { self.refused.push(t); } } } }
  let Some(ec)=w.economy() else{return};
  let home=w.town_center().map(|b|b.center()).unwrap_or_else(|| w.my_units(Some(UnitKind::Villager)).first().map(|u|u.tile()).unwrap_or(TileCoord::new(8,8)));
  // Continuous villager production at every town.
  for tc in w.my_complete_buildings(Some(BuildingKind::TownCenter)) { if tc.idle() && ec.free_population()>0 && ec.can_afford(rules::unit_cost(UnitKind::Villager)) { o.send(Order::Train{building:tc.id(),kind:UnitKind::Villager}); } }
  // Keep the Steward economy running; direct idle hands are assigned only when needed.
  let idle=w.idle_units(Some(UnitKind::Villager));
  for v in idle.iter().take(24) { let wood=ec.stockpile().wood < 500; let k=if wood {ResourceKind::Wood} else if ec.stockpile().food<700 {ResourceKind::Food} else {ResourceKind::Gold}; if let Some(n)=w.nearest_resource(k,v.tile()) { o.send(Order::Gather{unit:v.id(),resource:n.id}); } }
  // Housing in batches, never allow the cap to stop the town.
  if ec.free_population()<8 && w.unfinished_buildings().is_empty() { self.build(w,o,BuildingKind::House,home); }
  // Army production comes online early and stays active.
  if w.my_buildings(Some(BuildingKind::Barracks)).is_empty() { self.build(w,o,BuildingKind::Barracks,home); }
  for b in w.my_complete_buildings(Some(BuildingKind::Barracks)) { if b.idle() && ec.can_afford(rules::unit_cost(UnitKind::Militia)) { o.send(Order::Train{building:b.id(),kind:UnitKind::Militia}); } }
  for b in w.my_complete_buildings(Some(BuildingKind::ArcheryRange)) { if b.idle() && ec.can_afford(rules::unit_cost(UnitKind::Archer)) { o.send(Order::Train{building:b.id(),kind:UnitKind::Archer}); } }
  // Expand after the economy has a foothold; place TCs by visible resource clusters.
  let towns=w.my_buildings(Some(BuildingKind::TownCenter)).len();
  if towns<8 && ec.stockpile().wood>=275 && ec.stockpile().stone>=100 && w.unfinished_buildings().is_empty() && w.my_units(Some(UnitKind::Villager)).len()>towns*20 {
   let mut spots=w.resources(None).into_iter().filter(|n| n.remaining>0).map(|n|n.tile).collect::<Vec<_>>();
   spots.sort_by_key(|t| distance_squared(*t,home));
   for p in spots { if w.my_buildings(Some(BuildingKind::TownCenter)).iter().all(|b|distance_squared(b.center(),p)>24*24) { self.build(w,o,BuildingKind::TownCenter,p); break; } }
  }
  // One tower around each town, positioned to defend its workers.
  for tc in w.my_complete_buildings(Some(BuildingKind::TownCenter)) { if w.my_buildings(Some(BuildingKind::WatchTower)).iter().all(|b|distance_squared(b.center(),tc.center())>18*18) && ec.stockpile().stone>=50 { self.build(w,o,BuildingKind::WatchTower,tc.center()); break; } }
  let army=w.my_units(None).into_iter().filter(|u|u.alive()&&u.is_military()).map(|u|u.id()).collect::<Vec<_>>();
  if army.len()>=12 && w.tick()>=self.attack_at { if let Some(t)=w.known_enemy_buildings().into_iter().min_by_key(|b|distance_squared(b.center(),home)) { self.attack_at=w.tick()+300; o.send(Order::FormationMove{units:army,formation:Formation::Line,to:t.center(),queued:false,attack_move:true}); } }
 }
}
impl Ai { fn build(&mut self,w:&World,o:&mut Orders,k:BuildingKind,near:TileCoord) { let Some(ec)=w.economy() else{return}; if !ec.can_afford(rules::building_cost(k)) || !w.unfinished_buildings().is_empty(){return} let Some(site)=w.find_build_site(k,near,24,1,&self.refused) else{return}; let Some(v)=w.my_units(Some(UnitKind::Villager)).into_iter().filter(|u|w.land_reachable(u.tile(),site)).min_by_key(|u|distance_squared(u.tile(),near)) else{return}; let seq=o.send(Order::Build{builders:vec![v.id()],kind:k,origin:site}); self.asked.insert(seq,site); } }
