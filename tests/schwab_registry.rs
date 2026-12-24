//! Registry readiness skip/failover tests for OAuth-backed sources.
//!
//! Implements T013/T020 of `specs/049-charles-schwab-data-source/tasks.md`.

use std::sync::Arc;

use obolargus_core::market_data::error::MarketDataProviderError;
use obolargus_core::market_data::load::SourceNotice;
use obolargus_core::market_data::provider::{
    MarketDataProvider, SourceConnectionState, SourceConnectionStatus,
};
use obolargus_core::market_data::registry::DataSourceRegistry;
use obolargus_core::market_data::types::{
    HistoricalRange, HistoricalRangeRequest, LatestBar, LatestBarRequest, PriceBar,
    TickerLookupHit, TickerLookupRequest, TickerLookupResult, TypedIdentifier,
};
use rust_decimal::Decimal;

struct Provider {
    id: &'static str,
    priority: i32,
    connection: Option<SourceConnectionStatus>,
    lookup_hit: bool,
}

#[async_trait::async_trait]
impl MarketDataProvider for Provider {
    fn source_id(&self) -> &str {
        self.id
    }
    fn display_name(&self) -> &str {
        self.id
    }
    fn supported_schemes(&self) -> &[String] {
        static SCHEMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        SCHEMES.get_or_init(|| vec!["TICKER".to_string(), "TICKER:*".to_string()])
    }
    fn enabled(&self) -> bool {
        true
    }
    fn priority(&self) -> i32 {
        self.priority
    }
    fn connection_status(&self) -> Option<SourceConnectionStatus> {
        self.connection.clone()
    }
    async fn get_latest_bar(
        &self,
        _request: LatestBarRequest,
    ) -> Result<LatestBar, MarketDataProviderError> {
        if !self.connection.as_ref().is_none_or(|s| s.is_ready()) {
            return Err(MarketDataProviderError::Unauthorized(
                "connect first".into(),
            ));
        }
        let date = chrono::NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        Ok(LatestBar {
            bar: PriceBar {
                as_of_date: date,
                open: Decimal::ONE,
                high: Decimal::ONE,
                low: Decimal::ONE,
                close: Decimal::ONE,
                adjclose: Decimal::ONE,
                volume: 1,
            },
            knowledge_date: date,
            source_id: self.id.to_string(),
        })
    }
    async fn get_historical_range(
        &self,
        request: HistoricalRangeRequest,
    ) -> Result<HistoricalRange, MarketDataProviderError> {
        if !self.connection.as_ref().is_none_or(|s| s.is_ready()) {
            return Err(MarketDataProviderError::Unauthorized(
                "connect first".into(),
            ));
        }
        Ok(HistoricalRange {
            bars: Vec::new(),
            knowledge_date: request.to,
            source_id: self.id.to_string(),
        })
    }
    async fn lookup_ticker(
        &self,
        request: TickerLookupRequest,
    ) -> Result<TickerLookupResult, MarketDataProviderError> {
        if !self.connection.as_ref().is_none_or(|s| s.is_ready()) {
            return Err(MarketDataProviderError::Unauthorized(
                "connect first".into(),
            ));
        }
        let hits = if self.lookup_hit {
            vec![TickerLookupHit {
                symbol: request.query.to_uppercase(),
                short_name: None,
                long_name: Some("Test".into()),
                quote_type: None,
                exchange: None,
                currency: None,
                schemes: vec![],
                relevance: Some(1.0),
            }]
        } else {
            vec![]
        };
        Ok(TickerLookupResult {
            hits,
            source_id: self.id.to_string(),
        })
    }
}

fn not_ready(id: &'static str, priority: i32) -> Arc<dyn MarketDataProvider + Send + Sync> {
    Arc::new(Provider {
        id,
        priority,
        lookup_hit: true,
        connection: Some(SourceConnectionStatus {
            state: SourceConnectionState::NotConnected,
            access_token_expires_at: None,
            refresh_token_expires_at: None,
            message: Some("Connect Charles Schwab.".into()),
        }),
    })
}

fn ready(id: &'static str, priority: i32) -> Arc<dyn MarketDataProvider + Send + Sync> {
    Arc::new(Provider {
        id,
        priority,
        lookup_hit: true,
        connection: None,
    })
}

#[tokio::test]
async fn unconnected_primary_is_skipped_and_fallback_answers() {
    let registry = DataSourceRegistry::new(vec![
        not_ready("charles_schwab", 5),
        ready("yahoo_finance", 10),
    ])
    .expect("registry");
    let outcome = registry
        .walk_latest_bar(LatestBarRequest::now(TypedIdentifier::new(
            "TICKER", "AAPL",
        )))
        .await;
    assert_eq!(outcome.bar.unwrap().source_id, "yahoo_finance");
    assert_eq!(outcome.skipped.len(), 1);
    assert_eq!(outcome.skipped[0].source_id, "charles_schwab");
    assert_eq!(
        outcome.skipped[0].state,
        SourceConnectionState::NotConnected
    );
    let notice = SourceNotice::from_skip(&outcome.skipped[0]);
    assert_eq!(notice.code, "authorization_required");
    assert_eq!(notice.source_id, "charles_schwab");

    let history = registry
        .walk_historical_range(
            HistoricalRangeRequest {
                identifier: TypedIdentifier::new("TICKER", "AAPL"),
                from: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
                to: chrono::NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(),
            },
            None,
        )
        .await;
    assert_eq!(history.range.unwrap().source_id, "yahoo_finance");
    assert_eq!(history.skipped.len(), 1);

    let lookup = registry
        .walk_ticker_lookup_exact("AAPL", "TICKER", None)
        .await;
    assert_eq!(lookup.matches[0].source_id, "yahoo_finance");
    assert_eq!(lookup.skipped.len(), 1);
}

#[tokio::test]
async fn explicit_unconnected_source_returns_unauthorized_without_fallback() {
    let registry = DataSourceRegistry::new(vec![
        not_ready("charles_schwab", 5),
        ready("yahoo_finance", 10),
    ])
    .expect("registry");
    let outcome = registry
        .walk_historical_range(
            HistoricalRangeRequest {
                identifier: TypedIdentifier::new("TICKER", "AAPL"),
                from: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
                to: chrono::NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(),
            },
            Some("charles_schwab"),
        )
        .await;
    assert!(outcome.range.is_none());
    assert!(matches!(
        outcome.error,
        Some(MarketDataProviderError::Unauthorized(_))
    ));
    assert!(outcome.skipped.is_empty());

    let lookup = registry
        .walk_ticker_lookup_exact("AAPL", "TICKER", Some("charles_schwab"))
        .await;
    assert!(lookup.matches.is_empty());
    assert!(matches!(
        lookup.error,
        Some(MarketDataProviderError::Unauthorized(_))
    ));
}

#[tokio::test]
async fn all_skipped_returns_unauthorized_and_detailed_lookup_exposes_skips() {
    let registry = DataSourceRegistry::new(vec![not_ready("charles_schwab", 5)]).expect("registry");
    let outcome = registry
        .walk_latest_bar(LatestBarRequest::now(TypedIdentifier::new(
            "TICKER", "AAPL",
        )))
        .await;
    assert!(outcome.bar.is_none());
    assert!(matches!(
        outcome.error,
        Some(MarketDataProviderError::Unauthorized(_))
    ));
    let (map, skipped) = registry
        .every_source_lookup_ticker_detailed(TickerLookupRequest {
            query: "AAPL".into(),
        })
        .await;
    assert!(map.is_empty());
    assert_eq!(skipped.len(), 1);
}

#[tokio::test]
async fn catalog_and_descriptor_expose_connection_metadata() {
    let registry = DataSourceRegistry::new(vec![
        not_ready("charles_schwab", 5),
        ready("yahoo_finance", 10),
    ])
    .expect("registry");
    let catalog = registry.catalog(None);
    let schwab = catalog
        .iter()
        .find(|entry| entry.source_id == "charles_schwab")
        .unwrap();
    assert!(schwab.connection.is_some());
    let yahoo = catalog
        .iter()
        .find(|entry| entry.source_id == "yahoo_finance")
        .unwrap();
    assert!(yahoo.connection.is_none());
    let json = serde_json::to_value(yahoo).unwrap();
    assert!(json.get("connection").is_none());
    let descriptors = registry.enumerate_sources();
    let schwab_desc = descriptors
        .iter()
        .find(|entry| entry.source_id == "charles_schwab")
        .unwrap();
    assert!(schwab_desc.connection.is_some());
}

#[test]
fn notices_are_derived_from_persisted_skipped_source_outcomes() {
    use obolargus_core::market_data::load::{
        LoadIdentifierOutcome, LoadOutcome, SourceOutcome, notices_from_identifiers,
    };
    let line = LoadIdentifierOutcome {
        identifier: TypedIdentifier::new("TICKER", "AAPL"),
        asset_id: None,
        asset_creation: obolargus_core::market_data::load::AssetCreation::NotRequested,
        attempted: true,
        outcome: LoadOutcome::Loaded,
        source_id: Some("yahoo_finance".into()),
        per_source: vec![
            SourceOutcome {
                source_id: "charles_schwab".into(),
                ok: false,
                error: Some("Connect Charles Schwab.".into()),
                skipped: true,
                display_name: Some("Charles Schwab".into()),
                skip_code: Some("authorization_required".into()),
            },
            SourceOutcome {
                source_id: "yahoo_finance".into(),
                ok: true,
                error: None,
                skipped: false,
                display_name: None,
                skip_code: None,
            },
        ],
        stored: None,
    };
    let notices = notices_from_identifiers(&[line]);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].source_id, "charles_schwab");
    assert_eq!(notices[0].display_name, "Charles Schwab");
    assert_eq!(notices[0].code, "authorization_required");
    assert_eq!(notices[0].message, "Connect Charles Schwab.");
}
