//! Prepare a field army during the advance to Imperial. Iron and food
//! pay for blades, timber for the bolt engines behind them.
use super::{Ai, View, Out, NONE, TECH, battery::bolt};
use aoe_sdk::{Age, BuildingKind as B, UnitKind as U, Order, Tech, distance_squared, rules};
use std::collections::BTreeSet;

impl Ai {
	/// Castle technologies cost four times and Imperial ones twelve times the old price. A rank is
	/// worth a part of the army that carries it, the one we have and the one ten minutes pay for.
	pub(super) fn repays(&self, v: &View<'_>, tech: Tech) -> bool {
		use Tech::*;
		let [foot, spears, mounted, engines] = self.town.host.map(|n| n as f64);
		let guns = v.men.iter().filter(|u| bolt(u.kind())).count() as f64;
		let blades = (foot - guns).max(0.);
		let income: u64 = v.eco.state.recent_deliveries.iter().sum();
		let soon = income as f64 * 10. * 0.45;
		let all = (foot + spears + mounted + engines).max(1.);
		let (gain, men, price) = match tech {
			ManAtArms | LongSwordsman => return true,
			TwoHandedSwordsman => (0.25, blades, 72.),
			Champion => (0.2, blades, 72.),
			Pikeman | Halberdier => (0.2, spears, 60.),
			Cavalier | Paladin => (0.2, mounted, 135.),
			Bloodlines => (0.14, mounted, 130.),
			ScaleBardingArmor | ChainBardingArmor | PlateBardingArmor => (0.08, mounted, 130.),
			LightCavalry | Hussar => (0.12, mounted, 80.),
			ScaleMailArmor | ChainMailArmor | PlateMailArmor => (0.1, blades + spears, 70.),
			Forging | IronCasting | BlastFurnace => (0.1, blades + spears + mounted, 80.),
			HeavyScorpion => (0.25, guns, 150.),
			Squires | Gambesons | Arson => (0.03, blades + spears, 70.),
			Fletching => (0.02, all, 80.),
			Conscription => (0.03, all, 80.),
			CappedRam | SiegeRam | SiegeEngineers => (0.04, engines + guns, 170.),
			Husbandry => (0.03, mounted, 130.),
			Masonry | GuardTower | MurderHoles | Architecture | Hoardings | Ballistics
				| BodkinArrow | Bracer => (0.01, all, 80.),
			Guilds | Spies => return true,
			// The ranks of single peoples.
			_ => (0.18, all, 80.),
		};
		let c = v.tech_cost(tech);
		let cost = f64::from(c.food + c.wood + c.gold + c.stone);
		cost <= gain * (men * price + soon * men / all)
	}

	// Money paid for one rank improves even units already deployed.
	// Where a whole line is absent, use the civilisation's replacement.
	pub(super) fn military_studies(&mut self,v:&View<'_>,o:&mut Out<'_>) {
		use Tech::*;
		let n=v.men.len();
		let [foot,spears,mounted,_]=self.town.host;
		let horse=self.town.cavalry;
		let riders=self.war.riders();
		let pikes=spears>=8 && (riders>5 || spears*3>=n);
		let imp=v.age==Age::Imperial;
		let advancing=v.studying(ImperialAge);
		let upgrade=imp || advancing;
		let quiet=self.war.danger()<5.;
		let mut plan=Vec::<(Tech,bool)>::new();
		if pikes {plan.push((Pikeman,true));}
		if horse && mounted>=3 {
			plan.extend([(Cavalier,true),(Bloodlines,true),(ScaleBardingArmor,true)]);
		}
		let sword=foot>=3 || (!horse && n>=4);
		if sword {
			plan.push((ManAtArms,true));
			if n>=6 {
				plan.push((LongSwordsman,true));
				if n>=12 {
					plan.extend([(TwoHandedSwordsman,true),(Champion,true)]);
				}
			}
		}
		if n>=9 {
			if !horse || foot+spears>mounted {plan.push((ScaleMailArmor,true));}
			plan.push((Forging,true));
		}
		if !upgrade && quiet && v.count>=50 && n<22 {
			// These first upgrades are enough to hold until the age is paid.
		} else if n>=15 {
			if horse {plan.push((ChainBardingArmor,true));}
			if foot+spears>=12 {
				plan.extend([(ChainMailArmor,true),(PlateMailArmor,true)]);
			}
			plan.extend([(IronCasting,true),(BlastFurnace,true)]);
			if pikes {plan.push((Halberdier,riders>=10));}
			if mounted>=7 {
				plan.extend([(ChainBardingArmor,horse),(PlateBardingArmor,horse),
					(Cavalier,horse || mounted>=14),(Husbandry,false)]);
			}
		}
		if let Some(c)=v.w.civilisation() {
			for row in c.technologies() {
				if !row.civilisation_specific || row.upgrades.is_empty()
					|| !matches!(row.building,B::Barracks|B::Stable) {continue;}
				let scale=if row.building==B::Stable {mounted} else {foot+spears};
				if scale>=6 && row.unlocks.iter().filter_map(|&k|c.unit_profile(k)).any(|p|
					p.armed && (p.strength>=500 || p.line==U::Militia || p.line==U::Knight)) {
					plan.push((row.tech,true));
				}
			}
		}
		if upgrade || n>=23 || !quiet {
			if n>=12 {plan.push((Fletching,false));}
			if foot>=15 {plan.extend([(Squires,false),(Arson,false)]);}
			if n>=23 {plan.extend([(BodkinArrow,false),(Masonry,false)]);}
			if n>=31 {
				plan.extend([(Conscription,false),(Bracer,false),(GuardTower,false),
					(Ballistics,false),(CappedRam,false),(Gambesons,false)]);
			}
			if mounted>=5 || v.count>=85 && (riders>3 || v.eco.stockpile().gold<90 || v.count>=105) {
				plan.extend([(LightCavalry,false),(Bloodlines,false),(ScaleBardingArmor,false)]);
			}
			if mounted>=20 {
				plan.push((Paladin,mounted>=31 && v.count>125));
				plan.push((Hussar,false));
			}
			if n>=42 {
				plan.extend([(SiegeEngineers,false),(MurderHoles,false),(Pikeman,false),
					(Halberdier,false),(Architecture,false),(Hoardings,false),(SiegeRam,false)]);
			}
		}
		if v.count>=105 && (self.land.treeless || n>=60) {plan.push((Guilds,false));}
		// The Spies price depends on the active opponents. Purchase
		// from genuine surplus only, and use the exact quote.
		let intel=&v.eco.state.spies;
		if imp && n>=90 && !intel.targets.is_empty() && intel.kings.is_empty()
			&& o.bank.gold>=intel.gold.saturating_add(if n>235 {525} else {1150})
			&& !v.studying(Spies) && self.due("spy reports",v.now,210)
			&& let Some(place)=v.b.iter().find(|b|b.kind()==B::Castle && b.idle()) {
			o.bank.gold-=intel.gold;
			self.send(o,Order::Research{building:place.id(),tech:Spies},"locate",TECH,Spies as u64);
		}
		let mut cells=BTreeSet::new();
		let mut held=false;
		let r=v.eco.state.recent_deliveries;
		for (tech,save) in plan {
			let Some(building)=self.desk(v,tech,1) else {continue;};
			if cells.contains(&building) {continue;}
			if !self.repays(v,tech) {continue;}
			let price=v.tech_cost(tech);
			if o.pay(price) {
				self.send(o,Order::Research{building,tech},"armoury",TECH,tech as u64);
				cells.insert(building);
			} else if save && !held {
				let strategic=matches!(tech,TwoHandedSwordsman|Champion|Cavalier|LongSwordsman);
				let eta=if strategic {2} else {1};
				let near=|want:u32,have:u32,flow:u64| u64::from(want.saturating_sub(have))<=flow*eta;
				if near(price.gold,o.bank.gold,r[2]) && near(price.food,o.bank.food,r[0])
					&& near(price.wood,o.bank.wood,r[1]) {
					o.save(price);
					held=true;
					cells.insert(building);
				}
			}
		}
	}

	pub(super) fn workshops(&mut self,v:&View<'_>,o:&mut Out<'_>,dry:bool) {
		if v.done(B::SiegeWorkshop)==0 {return;}
		let options=v.options(B::SiegeWorkshop);
		let gun=options.iter().copied().find(|&k|bolt(k));
		let ram=options.iter().copied().find(|&k|{
			let p=v.w.civilisation().and_then(|c|c.unit_profile(k)).unwrap_or_else(||rules::unit_profile(k));
			p.line==U::BatteringRam || p.armed && p.range==1 && k!=U::Engineer
		});
		self.war.ramless=ram.is_none();
		let mut guns=v.men.iter().filter(|u|bolt(u.kind())).count();
		let bodies=v.men.len().saturating_sub(guns);
		let mut rams=v.men.iter().filter(|u|self.of(u.kind()).siege).count();
		for kind in v.b.iter().filter(|b|b.kind()==B::SiegeWorkshop)
			.flat_map(|b|b.state.queued_units()) {
			guns+=usize::from(bolt(kind));
			rams+=usize::from(Some(kind)==ram);
		}
		let gun_age=!Self::lacks(v,Tech::HeavyScorpion);
		let mature=v.castle();
		let flow=v.eco.state.recent_deliveries;
		let want_rams=if bodies>=23 && mature {(2+bodies/64).min(20)} else {0};
		let want_guns=if dry { (bodies/9).min(5) }
			// Against ranks of swords three bolts for ten men win at even cost; against riders and
			// archers a few are enough.
			else if gun_age { (1+bodies/4).min(190) }
			else { (1+bodies/6).min(104) };
		// The rest of the three for ten men waits for planks nobody else needs: fields, Houses
		// and towns are built of the same wood, and a poor realm with guns is still poor.
		let core=want_guns;
		let want_guns=if !dry && v.count>=115 && self.war.on_foot() {
			want_guns.max((2+bodies*3/10).min(190))
		} else {want_guns};
		self.war.bolts_owed=want_guns.saturating_sub(guns);
		let supplied=v.eco.free_population()>4 && !dry && v.done(B::Farm)>v.count/3;
		let mut reserved=None;
		if gun_age && guns>=6 && supplied && bodies>=25
			&& let Some(building)=self.desk(v,Tech::HeavyScorpion,1) {
			let cost=v.tech_cost(Tech::HeavyScorpion);
			if !self.repays(v,Tech::HeavyScorpion) {
				// Bolts of the old kind do as well for that money.
			} else if o.pay(cost) {
				self.send(o,Order::Research{building,tech:Tech::HeavyScorpion},
					"heavy bolts",TECH,Tech::HeavyScorpion as u64);
				reserved=Some(building);
			} else if flow[1]>360 && flow[0]>520 && (guns>=9 || bodies>=44)
				&& self.war.danger()<bodies as f64*0.45
				&& (v.eco.has_researched(Tech::TwoHandedSwordsman) || Self::lacks(v,Tech::TwoHandedSwordsman)) {
				// A few purchases still go through first when food is tight.
				o.save(cost);
				return;
			}
		}
		let front=self.war.front().unwrap_or(v.home);
		let mut shops:Vec<_>=v.b.iter().filter(|b|b.kind()==B::SiegeWorkshop && b.idle()
			&& Some(b.id())!=reserved).collect();
		shops.sort_unstable_by_key(|b|(distance_squared(b.center(),front), b.id()));
		let mut room=v.eco.free_population();
		let threatened=self.war.danger()>7.;
		for shop in shops {
			if room==0 {break;}
			let need_ram=rams<want_rams && ram.is_some();
			let need_bolt=guns<want_guns && gun.is_some();
			let breach=need_ram && !threatened && (guns>=3 && rams<2 || !need_bolt || guns>=6*rams+4);
			let choice=if breach {ram} else if need_bolt {gun} else if need_ram {ram} else {None};
			let Some(kind)=choice else {break;};
			let extra=bolt(kind) && guns>=core && !threatened;
			if extra && (o.bank.wood<270 || o.bank.gold<150) {
				// The third ram keeps its turn.
				break;
			}
			let price=v.unit_cost(kind);
			let buffer=if threatened {0} else if !supplied {85} else {25};
			if o.bank.wood<price.wood+buffer || o.bank.gold<price.gold+if guns<3 || threatened {0} else {28} {
				if supplied && rams<2 && bodies>=30 && !threatened && flow[2]>145 {
					o.bank.wood=o.bank.wood.saturating_sub(price.wood);
					o.bank.gold=o.bank.gold.saturating_sub(price.gold);
				}
				break;
			}
			if !o.pay(price) {break;}
			if bolt(kind) {guns+=1;} else {rams+=1;}
			self.send(o,Order::Train{building:shop.id(),kind},"battery recruit",NONE,0);
			room-=1;
		}
	}
}
