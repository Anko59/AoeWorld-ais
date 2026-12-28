//! Remote clients consume the two bounded responses served for their own seat.
use super::{
    UnitProfile, native_age, native_building, native_tech, native_unit, public_unit, stock,
};
use crate::{Age, BuildingKind, Stockpile, Tech, UnitKind};
use aoe_simulation::{
    BrowserContent,
    civilisation::{NativeBrowserContent, NativeBrowserSeat, PriceTarget, unit_production_price},
};

pub struct Catalogue {
    menu: BrowserContent,
    native: Option<NativeBrowserContent>,
}

fn mask(techs: &[Tech]) -> u128 {
    techs
        .iter()
        .fold(0, |bits, &tech| bits | native_tech(tech).bit())
}

impl Catalogue {
    /// Pass the rules and native bodies of the same world and primary unit.
    /// Two empty bodies are the game's standard rules without a seat pack.
    pub fn decode(rules: &[u8], native: &[u8]) -> Result<Self, &'static str> {
        if rules.is_empty() && native.is_empty() {
            return Ok(Self {
                menu: BrowserContent::decode(&aoe_simulation::browser_content())?,
                native: None,
            });
        }
        if native.len() > aoe_simulation::civilisation::MAX_NATIVE_ROSTER_BYTES {
            return Err("invalid catalogue lengths");
        }
        let (menu, native) = BrowserContent::decode_seat(rules, native)?;
        Ok(Self {
            menu,
            native: Some(native),
        })
    }

    /// Zero-based card position, including overflow pages.
    pub fn build_place(&self, kind: BuildingKind) -> Option<u8> {
        self.menu.build_place(native_building(kind))
    }

    pub fn train_place(&self, site: BuildingKind, kind: UnitKind) -> Option<u8> {
        self.menu
            .train_place(native_building(site), native_unit(kind))
    }

    pub fn current(&self, kind: UnitKind, researched: &[Tech]) -> Option<UnitKind> {
        let kind = native_unit(kind);
        self.menu.unit(kind).filter(|unit| !unit.sites.is_empty())?;
        Some(public_unit(self.menu.current(kind, mask(researched))))
    }

    pub fn trainable(&self, site: BuildingKind) -> Vec<UnitKind> {
        let building = native_building(site);
        let Some(site) = self.menu.building(building) else {
            return Vec::new();
        };
        // The building's own button order first, as `rules::trainable` lists
        // it; units only this seat has follow by code.
        let common = aoe_simulation::trainable_units(building);
        let mut kinds: Vec<_> = self
            .menu
            .training_kinds()
            .filter(|&kind| site.trains(kind as u16))
            .collect();
        kinds.sort_by_key(|kind| {
            common
                .iter()
                .position(|unit| unit == kind)
                .unwrap_or(common.len())
        });
        kinds.into_iter().map(public_unit).collect()
    }

    pub fn training_options(
        &self,
        site: BuildingKind,
        age: Age,
        researched: &[Tech],
    ) -> Vec<UnitKind> {
        let researched = mask(researched);
        let age = native_age(age) as u8;
        let site = native_building(site);
        self.menu
            .units
            .iter()
            .filter(|unit| unit.age <= age && self.menu.offered(site, unit.combat.kind, researched))
            .map(|row| public_unit(row.combat.kind))
            .collect()
    }

    pub fn unit(&self, kind: UnitKind) -> Option<(&str, Option<u16>, UnitProfile)> {
        let kind = native_unit(kind);
        let unit = self.menu.unit(kind)?;
        let owner = self.native.as_ref().and_then(NativeBrowserContent::owner);
        let (name, portrait) = NativeBrowserSeat::unit_identity(owner, kind)?;
        let age = [Age::Dark, Age::Feudal, Age::Castle, Age::Imperial][unit.age as usize];
        let row = UnitProfile::from_combat(public_unit(unit.line), unit.class, age, &unit.combat);
        Some((name, portrait, row))
    }

    pub fn building(&self, kind: BuildingKind) -> Option<(&str, Option<u16>)> {
        let kind = native_building(kind);
        let owner = self.native.as_ref().and_then(NativeBrowserContent::owner);
        NativeBrowserSeat::building_identity(owner, kind)
    }

    /// Return the actor after research. Orders still target the original site.
    pub fn current_building(
        &self,
        kind: BuildingKind,
        researched: &[Tech],
    ) -> Option<BuildingKind> {
        let kind = native_building(kind);
        self.menu.building(kind)?;
        BuildingKind::from_code(self.menu.current_building(kind, mask(researched)) as u8)
    }

    pub fn buildings(&self) -> Vec<BuildingKind> {
        self.menu
            .buildings
            .iter()
            .filter(|r| r.buildable)
            .filter_map(|row| BuildingKind::from_code(row.kind))
            .collect()
    }

    pub fn unit_cost(&self, kind: UnitKind, techs: &[Tech]) -> Option<Stockpile> {
        let kind = native_unit(kind);
        let base = self.menu.unit(kind)?.combat.training?.cost.into();
        let prices = self
            .native
            .as_ref()
            .and_then(|n| n.owner())
            .map(|r| r.prices());
        Some(stock(unit_production_price(
            prices,
            kind,
            mask(techs),
            base,
        )))
    }

    pub fn building_cost(&self, kind: BuildingKind, techs: &[Tech]) -> Option<Stockpile> {
        let kind = native_building(kind);
        let base = self.menu.building(kind)?.cost;
        Some(stock(self.native.as_ref().and_then(|n| n.owner()).map_or(
            base,
            |r| {
                r.prices()
                    .price(PriceTarget::Building(kind), mask(techs), base)
            },
        )))
    }
}
