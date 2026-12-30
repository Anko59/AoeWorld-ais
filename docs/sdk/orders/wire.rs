use super::Order;
use aoe_protocol::GameplayClientMessage;

impl Order {
    /// The wire message carrying this order under `sequence`.
    pub fn message(&self, sequence: u64) -> Option<GameplayClientMessage> {
        use GameplayClientMessage as M;
        use aoe_protocol::AbbotCommand as A;
        use aoe_protocol::GovernorCommand as C;
        use aoe_protocol::RangerCommand as R;
        fn ranger(sequence: u64, unit: aoe_core::EntityId, command: R) -> GameplayClientMessage {
            GameplayClientMessage::RangerOrder {
                sequence,
                ranger_id: unit,
                command,
            }
        }
        fn abbot(sequence: u64, unit: aoe_core::EntityId, command: A) -> GameplayClientMessage {
            GameplayClientMessage::AbbotOrder {
                sequence,
                abbot_id: unit,
                command,
            }
        }
        fn governor(sequence: u64, unit: aoe_core::EntityId, command: C) -> GameplayClientMessage {
            GameplayClientMessage::GovernorOrder {
                sequence,
                governor_id: unit,
                command,
            }
        }
        if let Order::CaptainPacifySelection { units, .. } = self
            && !M::valid_selection(units)
        {
            return None;
        }
        Some(match self.clone() {
            // Such a list cannot be decoded, and the server drops the seat.
            Order::TrainBatch { buildings, .. }
                if !(1..=aoe_protocol::MAX_TRAIN_BATCH).contains(&buildings.len()) =>
            {
                return None;
            }
            Order::Relic(action) => M::RelicOrder { sequence, action },
            Order::Deal { player, action } => {
                if !action.valid() {
                    return None;
                }
                M::DealOrder {
                    sequence,
                    player,
                    action,
                }
            }
            Order::DiplomacyMessage { player, message } => M::DiplomacyMessageOrder {
                sequence,
                player,
                message,
            },
            Order::Diplomacy { player, stance } => M::DiplomacyOrder {
                sequence,
                player,
                stance,
            },
            Order::Tribute {
                player,
                market,
                resource,
                amount,
            } => M::TributeOrder {
                sequence,
                player,
                market,
                resource,
                amount,
            },
            Order::SetStance { units, stance } => M::StanceOrder {
                sequence,
                unit_ids: units,
                stance,
            },
            Order::Garrison { unit, building } => M::GarrisonOrder {
                sequence,
                entity_id: unit,
                building_id: building,
            },
            Order::Trade { unit, building } => M::TradeOrder {
                sequence,
                entity_id: unit,
                building_id: building,
            },
            Order::Ungarrison { building, unit } => M::UngarrisonOrder {
                sequence,
                building_id: building,
                entity_id: unit,
            },
            Order::Load { units, transport } => M::LoadOrder {
                sequence,
                unit_ids: units,
                transport_id: transport,
            },
            Order::Unload { transport, to } => M::UnloadOrder {
                sequence,
                transport_id: transport,
                destination: to,
            },
            Order::SetFormation { units, formation } => M::FormationOrder {
                sequence,
                unit_ids: units,
                formation,
                destination: None,
                queued: false,
                attack_move: false,
            },
            Order::FormationMove {
                units,
                formation,
                to,
                queued,
                attack_move,
            } => M::FormationOrder {
                sequence,
                unit_ids: units,
                formation,
                destination: Some(aoe_core::WorldPosition::from_tile_center(to).ok()?),
                queued,
                attack_move,
            },
            Order::AutoScout { unit, enabled } => M::AutoScoutOrder {
                sequence,
                unit_ids: vec![unit],
                enabled,
            },
            Order::FarmReseed { building, add } => M::FarmReseedOrder {
                sequence,
                building_id: building,
                add,
            },
            Order::SetRally { building, target } => M::SetRallyOrder {
                sequence,
                building_id: building,
                target,
            },
            Order::Move { unit, to } => M::MoveOrder {
                sequence,
                entity_id: unit,
                destination: aoe_core::WorldPosition::from_tile_center(to).ok()?,
                attack_move: false,
            },
            Order::MoveTo { unit, to } => M::MoveOrder {
                sequence,
                entity_id: unit,
                destination: to,
                attack_move: false,
            },
            Order::QueueMove {
                unit,
                to,
                attack_move,
            } => M::QueueMoveOrder {
                sequence,
                entity_id: unit,
                destination: aoe_core::WorldPosition::from_tile_center(to).ok()?,
                attack_move,
            },
            Order::CaptainPacify { unit, to } => M::CaptainOrder {
                sequence,
                entity_id: unit,
                command: aoe_protocol::CaptainCommand::Pacify { destination: to },
            },
            Order::CaptainPacifySelection { units, to } => M::CaptainPacifySelectionOrder {
                sequence,
                entity_ids: units,
                destination: to,
            },
            Order::CaptainTrain { unit, enabled } => M::CaptainOrder {
                sequence,
                entity_id: unit,
                command: aoe_protocol::CaptainCommand::SetTraining { enabled },
            },
            Order::StewardSettings {
                unit,
                weights,
                cap,
                training,
            } => M::StewardSettingsOrder {
                sequence,
                steward_id: unit,
                weights,
                cap,
                training,
            },
            Order::StewardDismiss { unit } => M::StewardDismissOrder {
                sequence,
                steward_id: unit,
            },
            Order::AbbotAttachCaptain { unit, captain } => {
                abbot(sequence, unit, A::AttachCaptain { captain })
            }
            Order::AbbotAttachTown { unit, at } => abbot(sequence, unit, A::AttachTown { at }),
            Order::AbbotCollectRelics { unit } => abbot(sequence, unit, A::CollectRelics),
            Order::AbbotRelease { unit } => abbot(sequence, unit, A::Release),
            Order::RangerSweep { unit, at } => ranger(sequence, unit, R::Sweep { at }),
            Order::RangerWatch { unit, at } => ranger(sequence, unit, R::Watch { at }),
            Order::RangerRelease { unit } => ranger(sequence, unit, R::Release),
            Order::GovernorFocus { unit, weights } => {
                governor(sequence, unit, C::Focus { weights })
            }
            Order::GovernorFoundTown { unit, near } => {
                governor(sequence, unit, C::FoundTown { near })
            }
            Order::GovernorTrainSteward { unit, at } => {
                governor(sequence, unit, C::TrainSteward { at })
            }
            Order::GovernorRelease { unit } => governor(sequence, unit, C::Release),
            Order::ManagerReserve { share } => {
                if share.is_some_and(|s| s > 100) {
                    return None;
                }
                M::ManagerReserveOrder { sequence, share }
            }
            Order::VassalSettings { unit, settings } => M::VassalSettingsOrder {
                sequence,
                vassal_id: unit,
                settings,
            },
            Order::CaptainMix { unit, mix } => M::CaptainOrder {
                sequence,
                entity_id: unit,
                command: aoe_protocol::CaptainCommand::SetMix { mix },
            },
            Order::Stop { unit } => M::StopOrder {
                sequence,
                unit_ids: vec![unit],
            },
            Order::Gather { unit, resource } => M::GatherOrder {
                sequence,
                entity_id: unit,
                resource_id: resource,
            },
            Order::Build {
                builders,
                kind,
                origin,
            } => M::BuildOrder {
                sequence,
                builder_ids: builders,
                kind,
                origin,
                queued: false,
            },
            Order::BuildBridge { builders, from, to } => M::BuildBridgeOrder {
                sequence,
                builder_ids: builders,
                from,
                to,
                queued: false,
            },
            Order::BuildWall {
                builders,
                kind,
                from,
                to,
            } => M::BuildWallOrder {
                sequence,
                builder_ids: builders,
                kind,
                from,
                to,
                queued: false,
            },
            Order::Construct { builders, building } => M::ConstructOrder {
                sequence,
                builder_ids: builders,
                building_id: building,
            },
            Order::CancelConstruction { building } => M::CancelConstructionOrder {
                sequence,
                building_id: building,
            },
            Order::Farm { unit, farm } => M::FarmOrder {
                sequence,
                entity_id: unit,
                farm_id: farm,
            },
            Order::Train { building, kind } => M::TrainOrder {
                sequence,
                building_id: building,
                kind,
            },
            Order::CancelProduction {
                building,
                entry_id,
                batch,
            } => {
                if batch {
                    M::CancelProductionBatchOrder {
                        sequence,
                        building_id: building,
                        entry_id,
                    }
                } else {
                    M::CancelProductionOrder {
                        sequence,
                        building_id: building,
                        entry_id,
                    }
                }
            }
            Order::Research { building, tech } => M::ResearchOrder {
                sequence,
                building_id: building,
                tech,
            },
            Order::Attack { unit, target } => M::AttackOrder {
                sequence,
                entity_id: unit,
                target_id: target,
            },
            Order::Hunt { units, animal } => M::HuntOrder {
                sequence,
                unit_ids: units,
                animal_id: animal,
            },
            Order::MarketBuy { building, resource } => M::MarketBuy {
                sequence,
                building_id: building,
                resource,
            },
            Order::MarketSell { building, resource } => M::MarketSell {
                sequence,
                building_id: building,
                resource,
            },
            Order::MarketTrade {
                building,
                resource,
                buy,
                lots,
            } => {
                if !(1..=aoe_protocol::MARKET_MAX_LOTS).contains(&lots) {
                    return None;
                }
                M::MarketTradeOrder {
                    sequence,
                    building_id: building,
                    resource,
                    buy,
                    lots,
                }
            }
            Order::Delete { entities } => M::DeleteOrder {
                sequence,
                entity_ids: entities,
            },
            Order::TownBell { building } => M::TownBellOrder {
                sequence,
                building_id: building,
            },
            Order::BackToWork { building } => M::BackToWorkOrder {
                sequence,
                building_id: building,
            },
            Order::Patrol { units, to } => M::PatrolSelectionOrder {
                sequence,
                entity_ids: units,
                destination: to,
            },
            Order::MoveSelection {
                units,
                formation,
                to,
                queued,
                attack_move,
            } => M::MoveSelectionOrder {
                sequence,
                unit_ids: units,
                formation,
                destination: to,
                queued,
                attack_move,
            },
            Order::AttackSelection { units, target } => M::AttackSelectionOrder {
                sequence,
                entity_ids: units,
                target_id: target,
            },
            Order::GatherSelection { units, resource } => M::GatherSelectionOrder {
                sequence,
                entity_ids: units,
                resource_id: resource,
            },
            Order::GarrisonSelection { units, building } => M::GarrisonSelectionOrder {
                sequence,
                entity_ids: units,
                building_id: building,
            },
            Order::DropOffSelection { units, building } => M::DropOffSelectionOrder {
                sequence,
                entity_ids: units,
                building_id: building,
            },
            Order::TrainBatch { buildings, kind } => M::TrainBatchOrder {
                sequence,
                kind,
                building_ids: buildings,
            },
            Order::AlliedTrade { unit, tile } => M::AlliedTradeOrder {
                sequence,
                entity_id: unit,
                tile,
            },
            Order::AlliedVictory { enabled } => M::AlliedVictoryOrder { sequence, enabled },
            Order::AlliedFlare { tile } => M::AlliedFlareOrder { sequence, tile },
            Order::Chat { audience, body } => M::MatchChatOrder {
                sequence,
                audience,
                body,
            },
        })
    }
}
