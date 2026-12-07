//! Guards the curated `prelude` surface against drift.

use obolargus_core::prelude::*;

#[test]
fn prelude_exports_the_public_types() {
    assert!(!VERSION.is_empty());

    let names = [
        std::any::type_name::<Asset>(),
        std::any::type_name::<Portfolio>(),
        std::any::type_name::<Position>(),
        std::any::type_name::<Issuer>(),
        std::any::type_name::<Event>(),
        std::any::type_name::<Rule>(),
        std::any::type_name::<AssetId>(),
        std::any::type_name::<PortfolioId>(),
        std::any::type_name::<DomainError>(),
        std::any::type_name::<AutomationError>(),
        std::any::type_name::<MorpheusError>(),
        std::any::type_name::<MarketDataProviderError>(),
        std::any::type_name::<DataDomain>(),
        std::any::type_name::<BxWealthError>(),
        std::any::type_name::<ImportError>(),
        std::any::type_name::<TemporalError>(),
        std::any::type_name::<FlowDocument>(),
    ];
    assert!(names.iter().all(|name| !name.is_empty()));
}
