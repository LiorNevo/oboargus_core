# obolargus-core

Shared domain primitives for the Obolargus platform. A git submodule of the
parent Obolargus repository; see `../specs/architecture/` for the system design and
`../specs/001-boilerplate-submodules/` for the governing feature.

## Contents

- `lib.rs` — crate documentation, module declarations, and the `VERSION`
  constant.
- `domain/` — the high-level financial domain model (see below).
- `automation/` — flow document, validation, expression evaluator, node
  registry, runtime, persistence, templates, and triggers (spec 030).
- `bx_wealth/` — corpus organization, statement parsers, staging, review, and
  migration package generation (spec 040).
- `data_dictionary/` — canonical JSON Schema projection of the entity and fact
  model.
- `imports/` — generic document-import platform (adapters, detection,
  canonical records, staging, commit).
- `market_data/` — provider abstraction, registry, identifier mapping, load and
  history, reconciliation, calendars, and audit rows.
- `morpheus/` — agent chat domain model, provider contracts, approvals,
  compaction, retention, skills, and surfaces.
- `temporal/` — bitemporal facts, observations, instant/resolution helpers, and
  verification.
- `bin_helpers.rs` and `src/bin/` — migration/test-database helpers used by the
  maintenance binaries.
- `common.rs` — test-only shared fixture (`#[cfg(test)]` body).

## Domain module

`obolargus_core::domain` implements the high-level domain model from
`../specs/015-database-uml-domains/spec.md` (schema + typed Rust API per
`../specs/016-implement-domain-model/spec.md`): `Portfolio` (a DAG — any level
may carry accounting), `Issuer` (its own parent/child DAG of legal
entities), `Asset`, `Position` (derived from events), `Event` (immutable,
append-only), the three dual-temporal reference-data entities, the
external-identifier entities `AssetIdentifier` / `IssuerIdentifier` (ISIN,
ticker, CUSIP, Bloomberg ID, LEI, ... — indexed `(scheme, value)` keys with
an open scheme vocabulary), and `Rule` (a rule expression in a **shared**
rule catalog, categorized by the effect it has — `all_assets`,
`portfolio_data`, `positions`, `events`, ... — with an open category
vocabulary; one rule can govern any number of portfolios). The module is the
only sanctioned way to read
and write the model; `domain::model_description()` returns the
machine-readable description of every entity, field, aggregate,
relationship, and invariant.

## Development

- Tests: `cargo test --all-targets`
- Lint: `cargo clippy --all-targets -- -D warnings`
- Coverage: `cargo llvm-cov --all-targets` (threshold 90%+)
- Docs: `cargo doc --no-deps`

From the parent repo: `make test|lint|test-coverage PROJ=obolargus_core`.
