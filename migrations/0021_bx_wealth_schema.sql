-- 0021_bx_wealth_schema.sql
--
-- BX Wealth corpus organization, portfolio import, review, and migration
-- metadata. Implements the data model in
-- specs/040-bx-wealth-import/data-model.md.
--
-- The migration is additive and idempotent: all objects use IF NOT EXISTS and
-- the schema marker insert is conflict-safe.

-- =============================================================================
-- Final data
-- =============================================================================

CREATE TABLE IF NOT EXISTS bx_approved_datasets (
    id                  UUID PRIMARY KEY,
    owner_id            TEXT NOT NULL,
    version             INTEGER NOT NULL CHECK (version >= 1),
    corpus_fingerprint  TEXT NOT NULL,
    record_counts       JSONB NOT NULL DEFAULT '{}'::jsonb,
    totals              JSONB NOT NULL DEFAULT '{}'::jsonb,
    source_run_id       UUID NULL,
    approved_at         TIMESTAMPTZ NOT NULL,
    approved_by         TEXT NOT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, version)
);

CREATE TABLE IF NOT EXISTS bx_funds (
    id              UUID PRIMARY KEY,
    owner_id        TEXT NOT NULL,
    short_code      TEXT NOT NULL,
    legal_name      TEXT NOT NULL,
    strategy        TEXT NOT NULL CHECK (strategy IN (
        'real_estate', 'private_equity', 'tactical_opportunities',
        'growth_equity', 'life_sciences', 'corporate_equity'
    )),
    currency        TEXT NOT NULL DEFAULT 'USD',
    status          TEXT NOT NULL DEFAULT 'active' CHECK (status IN (
        'active', 'closed', 'realized', 'unknown'
    )),
    vintage_year    INTEGER NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, short_code)
);

CREATE TABLE IF NOT EXISTS bx_fund_aliases (
    fund_id             UUID NOT NULL REFERENCES bx_funds(id) ON DELETE CASCADE,
    alias               TEXT NOT NULL,
    alias_normalized    TEXT NOT NULL,
    source              TEXT NOT NULL DEFAULT 'registry',
    PRIMARY KEY (fund_id, alias_normalized)
);
CREATE INDEX IF NOT EXISTS idx_bx_fund_aliases_normalized
    ON bx_fund_aliases(alias_normalized);

CREATE TABLE IF NOT EXISTS bx_wealth_portfolios (
    portfolio_id    UUID PRIMARY KEY REFERENCES portfolios(id) ON DELETE CASCADE,
    owner_id        TEXT NOT NULL,
    node_kind       TEXT NOT NULL CHECK (node_kind IN (
        'root', 'strategy', 'fund', 'corporate_equity'
    )),
    strategy        TEXT NULL,
    fund_id         UUID NULL REFERENCES bx_funds(id),
    sort_order      INTEGER NOT NULL DEFAULT 0,
    status          TEXT NOT NULL DEFAULT 'active' CHECK (status IN (
        'active', 'closed', 'realized', 'unknown'
    )),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CHECK (node_kind <> 'fund' OR (fund_id IS NOT NULL AND strategy IS NOT NULL)),
    CHECK (node_kind NOT IN ('root', 'corporate_equity') OR fund_id IS NULL)
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_bx_wealth_root
    ON bx_wealth_portfolios(owner_id) WHERE node_kind = 'root';
CREATE UNIQUE INDEX IF NOT EXISTS uq_bx_wealth_corporate_equity
    ON bx_wealth_portfolios(owner_id) WHERE node_kind = 'corporate_equity';
CREATE UNIQUE INDEX IF NOT EXISTS uq_bx_wealth_fund_portfolio
    ON bx_wealth_portfolios(fund_id) WHERE fund_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS bx_wealth_assets (
    asset_id        UUID PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,
    owner_id        TEXT NOT NULL,
    asset_kind      TEXT NOT NULL CHECK (asset_kind IN ('fund_interest', 'bx_units')),
    fund_id         UUID NULL REFERENCES bx_funds(id),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CHECK (asset_kind <> 'fund_interest' OR fund_id IS NOT NULL),
    CHECK (asset_kind <> 'bx_units' OR fund_id IS NULL)
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_bx_wealth_fund_asset
    ON bx_wealth_assets(fund_id) WHERE fund_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS uq_bx_wealth_bx_units_asset
    ON bx_wealth_assets(owner_id) WHERE asset_kind = 'bx_units';

CREATE TABLE IF NOT EXISTS bx_documents (
    id                      UUID PRIMARY KEY,
    owner_id                TEXT NOT NULL,
    dataset_id              UUID NOT NULL REFERENCES bx_approved_datasets(id),
    document_key            TEXT NOT NULL,
    report_key              TEXT NOT NULL,
    revision                INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    original_filename       TEXT NOT NULL,
    canonical_filename      TEXT NOT NULL,
    original_relative_path  TEXT NOT NULL,
    organized_relative_path TEXT NOT NULL,
    sha256                  TEXT NOT NULL,
    size_bytes              BIGINT NOT NULL CHECK (size_bytes > 0),
    mime_type               TEXT NOT NULL,
    document_family         TEXT NOT NULL CHECK (document_family IN (
        'schedule_k1', 'fund_distribution', 'fund_financial_statements',
        'capital_call', 'bx_distributions_account_summary',
        'ytd_distribution', 'bx_equity_statement', 'capital_call_schedule_a',
        'investor_statement', 'carried_interest_tax_estimate',
        'composite_withholding', 'k1_summary', 'ptet_summary',
        'side_by_side_election', 'gp_election_communication',
        'tax_residency_notice', 'unclassified'
    )),
    document_date           DATE NULL,
    period_start            DATE NULL,
    period_end              DATE NULL,
    tax_year                INTEGER NULL,
    fund_id                 UUID NULL REFERENCES bx_funds(id),
    jurisdiction            TEXT NULL,
    variant                 TEXT NULL,
    rendition_group         TEXT NULL,
    parent_document_id      UUID NULL REFERENCES bx_documents(id),
    classification_confidence NUMERIC(5,4) NULL CHECK (
        classification_confidence IS NULL OR
        (classification_confidence >= 0 AND classification_confidence <= 1)
    ),
    page_count              INTEGER NULL CHECK (page_count IS NULL OR page_count >= 0),
    created_at              TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, document_key),
    UNIQUE (owner_id, report_key, revision),
    CHECK (document_family NOT IN (
        'schedule_k1', 'k1_summary', 'ptet_summary',
        'composite_withholding', 'carried_interest_tax_estimate'
    ) OR tax_year IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS idx_bx_documents_fund_date
    ON bx_documents(owner_id, fund_id, document_date);
CREATE INDEX IF NOT EXISTS idx_bx_documents_family_date
    ON bx_documents(owner_id, document_family, document_date);
CREATE INDEX IF NOT EXISTS idx_bx_documents_tax
    ON bx_documents(owner_id, tax_year, jurisdiction);
CREATE INDEX IF NOT EXISTS idx_bx_documents_report_key
    ON bx_documents(report_key);

CREATE TABLE IF NOT EXISTS bx_document_content (
    document_id     UUID PRIMARY KEY REFERENCES bx_documents(id) ON DELETE CASCADE,
    content         BYTEA NOT NULL,
    sha256          TEXT NOT NULL,
    size_bytes      BIGINT NOT NULL CHECK (size_bytes > 0),
    mime_type       TEXT NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS bx_document_links (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    from_document_id    UUID NOT NULL REFERENCES bx_documents(id) ON DELETE CASCADE,
    to_document_id      UUID NOT NULL REFERENCES bx_documents(id) ON DELETE CASCADE,
    link_type           TEXT NOT NULL CHECK (link_type IN (
        'parent', 'schedule', 'rendition', 'duplicate', 'revision', 'supporting'
    )),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (from_document_id, to_document_id, link_type),
    CHECK (from_document_id <> to_document_id)
);

CREATE TABLE IF NOT EXISTS bx_capital_calls (
    id                      UUID PRIMARY KEY,
    dataset_id              UUID NOT NULL REFERENCES bx_approved_datasets(id),
    owner_id                TEXT NOT NULL,
    -- NULL identifies a notice-level non-fund program charge (for example,
    -- "Other Program Interest Expense") that still reconciles to the printed
    -- capital-call total.
    fund_id                 UUID NULL REFERENCES bx_funds(id),
    notice_date             DATE NOT NULL,
    due_date                DATE NOT NULL,
    currency                TEXT NOT NULL DEFAULT 'USD',
    carried_interest        NUMERIC(38,18) NOT NULL DEFAULT 0,
    mandatory_investment    NUMERIC(38,18) NOT NULL DEFAULT 0,
    optional_side_by_side   NUMERIC(38,18) NOT NULL DEFAULT 0,
    total_capital_investment NUMERIC(38,18) NOT NULL,
    financing_amount        NUMERIC(38,18) NOT NULL DEFAULT 0,
    total_amount_due        NUMERIC(38,18) NOT NULL,
    source_document_id      UUID NOT NULL REFERENCES bx_documents(id),
    source_page             INTEGER NOT NULL CHECK (source_page >= 1),
    natural_key             TEXT NOT NULL,
    knowledge_at            TIMESTAMPTZ NOT NULL,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, natural_key),
    CHECK (due_date >= notice_date)
);
CREATE INDEX IF NOT EXISTS idx_bx_capital_calls_fund_date
    ON bx_capital_calls(owner_id, fund_id, due_date);

CREATE TABLE IF NOT EXISTS bx_contributions (
    id                  UUID PRIMARY KEY,
    dataset_id          UUID NOT NULL REFERENCES bx_approved_datasets(id),
    owner_id            TEXT NOT NULL,
    capital_call_id     UUID NULL REFERENCES bx_capital_calls(id),
    fund_id             UUID NULL REFERENCES bx_funds(id),
    portfolio_id        UUID NOT NULL REFERENCES portfolios(id),
    investment_key      TEXT NOT NULL,
    investment_name     TEXT NOT NULL,
    investment_date     DATE NULL,
    election_period     TEXT NULL,
    source_line         TEXT NULL,
    effective_date      DATE NOT NULL,
    amount              NUMERIC(38,18) NOT NULL CHECK (amount > 0),
    amount_type         TEXT NOT NULL CHECK (amount_type IN (
        'carried_interest', 'mandatory', 'optional_side_by_side',
        'financing', 'other'
    )),
    currency            TEXT NOT NULL DEFAULT 'USD',
    source_document_id  UUID NOT NULL REFERENCES bx_documents(id),
    source_page         INTEGER NOT NULL CHECK (source_page >= 1),
    natural_key         TEXT NOT NULL,
    knowledge_at        TIMESTAMPTZ NOT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, natural_key),
    CHECK (fund_id IS NOT NULL OR amount_type IN ('financing', 'other'))
);
CREATE INDEX IF NOT EXISTS idx_bx_contributions_fund_date
    ON bx_contributions(owner_id, fund_id, effective_date);

CREATE TABLE IF NOT EXISTS bx_distributions (
    id                          UUID PRIMARY KEY,
    dataset_id                  UUID NOT NULL REFERENCES bx_approved_datasets(id),
    owner_id                    TEXT NOT NULL,
    fund_id                     UUID NOT NULL REFERENCES bx_funds(id),
    portfolio_id                UUID NOT NULL REFERENCES portfolios(id),
    investment_key              TEXT NOT NULL,
    investment_name             TEXT NOT NULL,
    investment_date             DATE NULL,
    sbs_election_period         TEXT NULL,
    source_line                 TEXT NULL,
    effective_date              DATE NOT NULL,
    return_of_capital           NUMERIC(38,18) NOT NULL DEFAULT 0,
    gain_on_investment          NUMERIC(38,18) NOT NULL DEFAULT 0,
    current_income              NUMERIC(38,18) NOT NULL DEFAULT 0,
    gross_performance_fees      NUMERIC(38,18) NOT NULL DEFAULT 0,
    performance_fee_adjustments NUMERIC(38,18) NOT NULL DEFAULT 0,
    subtotal_gross_distribution NUMERIC(38,18) NOT NULL,
    holdback                    NUMERIC(38,18) NOT NULL DEFAULT 0,
    firm_pending_third_party_loans NUMERIC(38,18) NOT NULL DEFAULT 0,
    third_party_loan            NUMERIC(38,18) NOT NULL DEFAULT 0,
    ptet_withholding            NUMERIC(38,18) NOT NULL DEFAULT 0,
    other_withholding           NUMERIC(38,18) NOT NULL DEFAULT 0,
    total_net_distribution      NUMERIC(38,18) NOT NULL,
    currency                    TEXT NOT NULL DEFAULT 'USD',
    source_document_id          UUID NOT NULL REFERENCES bx_documents(id),
    source_page                 INTEGER NOT NULL CHECK (source_page >= 1),
    natural_key                 TEXT NOT NULL,
    knowledge_at                TIMESTAMPTZ NOT NULL,
    created_at                  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, natural_key)
);
CREATE INDEX IF NOT EXISTS idx_bx_distributions_fund_date
    ON bx_distributions(owner_id, fund_id, effective_date);

CREATE TABLE IF NOT EXISTS bx_distribution_withholdings (
    id                  UUID PRIMARY KEY,
    owner_id            TEXT NOT NULL,
    distribution_id     UUID NOT NULL REFERENCES bx_distributions(id) ON DELETE CASCADE,
    jurisdiction        TEXT NOT NULL,
    withholding_type    TEXT NOT NULL CHECK (withholding_type IN (
        'federal', 'state', 'ptet', 'other'
    )),
    amount              NUMERIC(38,18) NOT NULL,
    source_document_id  UUID NOT NULL REFERENCES bx_documents(id),
    source_page         INTEGER NOT NULL CHECK (source_page >= 1),
    natural_key         TEXT NOT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, natural_key),
    UNIQUE (distribution_id, jurisdiction, withholding_type)
);

CREATE TABLE IF NOT EXISTS bx_bx_equity_distributions (
    id                  UUID PRIMARY KEY,
    dataset_id          UUID NOT NULL REFERENCES bx_approved_datasets(id),
    owner_id            TEXT NOT NULL,
    portfolio_id        UUID NOT NULL REFERENCES portfolios(id),
    effective_date      DATE NOT NULL,
    units_entitled      NUMERIC(38,18) NOT NULL,
    distribution_per_unit NUMERIC(38,18) NOT NULL,
    gross_amount        NUMERIC(38,18) NOT NULL,
    net_amount          NUMERIC(38,18) NOT NULL,
    payment_source      TEXT NULL,
    currency            TEXT NOT NULL DEFAULT 'USD',
    source_document_id  UUID NOT NULL REFERENCES bx_documents(id),
    source_page         INTEGER NOT NULL CHECK (source_page >= 1),
    natural_key         TEXT NOT NULL,
    knowledge_at        TIMESTAMPTZ NOT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, natural_key)
);

CREATE TABLE IF NOT EXISTS bx_valuation_snapshots (
    id                              UUID PRIMARY KEY,
    dataset_id                      UUID NOT NULL REFERENCES bx_approved_datasets(id),
    owner_id                        TEXT NOT NULL,
    fund_id                         UUID NOT NULL REFERENCES bx_funds(id),
    portfolio_id                    UUID NOT NULL REFERENCES portfolios(id),
    as_of_date                      DATE NOT NULL,
    carried_interest                NUMERIC(38,18) NOT NULL DEFAULT 0,
    mandatory_commitment            NUMERIC(38,18) NOT NULL DEFAULT 0,
    optional_side_by_side           NUMERIC(38,18) NOT NULL DEFAULT 0,
    total_remaining_invested_capital NUMERIC(38,18) NOT NULL,
    firm_pending_third_party_loans  NUMERIC(38,18) NOT NULL DEFAULT 0,
    third_party_loan                NUMERIC(38,18) NOT NULL DEFAULT 0,
    total_net_invested              NUMERIC(38,18) NOT NULL,
    unrealized_invested_capital     NUMERIC(38,18) NOT NULL,
    unrealized_carried_interest     NUMERIC(38,18) NOT NULL DEFAULT 0,
    total_unrealized_value          NUMERIC(38,18) NOT NULL,
    currency                        TEXT NOT NULL DEFAULT 'USD',
    source_document_id              UUID NOT NULL REFERENCES bx_documents(id),
    source_page                     INTEGER NOT NULL CHECK (source_page >= 1),
    natural_key                     TEXT NOT NULL,
    knowledge_at                    TIMESTAMPTZ NOT NULL,
    created_at                      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, natural_key),
    UNIQUE (owner_id, fund_id, as_of_date, source_document_id)
);
CREATE INDEX IF NOT EXISTS idx_bx_valuations_fund_date
    ON bx_valuation_snapshots(owner_id, fund_id, as_of_date);

CREATE TABLE IF NOT EXISTS bx_investment_details (
    id                          UUID PRIMARY KEY,
    dataset_id                  UUID NOT NULL REFERENCES bx_approved_datasets(id),
    owner_id                    TEXT NOT NULL,
    valuation_snapshot_id       UUID NOT NULL REFERENCES bx_valuation_snapshots(id) ON DELETE CASCADE,
    portfolio_id                UUID NOT NULL REFERENCES portfolios(id),
    fund_id                     UUID NOT NULL REFERENCES bx_funds(id),
    as_of_date                  DATE NOT NULL,
    investment_name             TEXT NOT NULL,
    investment_date             DATE NULL,
    sbs_election_period         TEXT NULL,
    remaining_invested_capital  NUMERIC(38,18) NOT NULL DEFAULT 0,
    firm_pending_third_party_loans NUMERIC(38,18) NOT NULL DEFAULT 0,
    third_party_loan            NUMERIC(38,18) NOT NULL DEFAULT 0,
    total_net_invested          NUMERIC(38,18) NOT NULL,
    unrealized_invested_capital NUMERIC(38,18) NOT NULL,
    unrealized_carried_interest NUMERIC(38,18) NOT NULL DEFAULT 0,
    total_unrealized_value      NUMERIC(38,18) NOT NULL,
    source_document_id          UUID NOT NULL REFERENCES bx_documents(id),
    source_page                 INTEGER NOT NULL CHECK (source_page >= 1),
    natural_key                 TEXT NOT NULL,
    UNIQUE (owner_id, natural_key)
);

CREATE TABLE IF NOT EXISTS bx_bx_equity_snapshots (
    id                      UUID PRIMARY KEY,
    dataset_id              UUID NOT NULL REFERENCES bx_approved_datasets(id),
    owner_id                TEXT NOT NULL,
    portfolio_id            UUID NOT NULL REFERENCES portfolios(id),
    as_of_date              DATE NOT NULL,
    units_granted           NUMERIC(38,18) NOT NULL DEFAULT 0,
    gross_withheld_for_taxes NUMERIC(38,18) NOT NULL DEFAULT 0,
    net_units               NUMERIC(38,18) NOT NULL DEFAULT 0,
    unvested_units          NUMERIC(38,18) NOT NULL DEFAULT 0,
    vested_restricted_units NUMERIC(38,18) NOT NULL DEFAULT 0,
    total_awards_settled    NUMERIC(38,18) NOT NULL DEFAULT 0,
    value_per_unit          NUMERIC(38,18) NOT NULL,
    total_value             NUMERIC(38,18) NOT NULL,
    currency                TEXT NOT NULL DEFAULT 'USD',
    source_document_id      UUID NOT NULL REFERENCES bx_documents(id),
    source_page             INTEGER NOT NULL CHECK (source_page >= 1),
    natural_key             TEXT NOT NULL,
    UNIQUE (owner_id, natural_key),
    UNIQUE (owner_id, as_of_date)
);

CREATE TABLE IF NOT EXISTS bx_bx_equity_awards (
    id                      UUID PRIMARY KEY,
    snapshot_id             UUID NOT NULL REFERENCES bx_bx_equity_snapshots(id) ON DELETE CASCADE,
    award_name              TEXT NOT NULL,
    award_date              DATE NULL,
    units_granted           NUMERIC(38,18) NOT NULL DEFAULT 0,
    gross_withheld_for_taxes NUMERIC(38,18) NOT NULL DEFAULT 0,
    net_units               NUMERIC(38,18) NOT NULL DEFAULT 0,
    unvested_units          NUMERIC(38,18) NOT NULL DEFAULT 0,
    vested_units            NUMERIC(38,18) NOT NULL DEFAULT 0,
    vested_restricted_units NUMERIC(38,18) NOT NULL DEFAULT 0,
    total_awards_settled    NUMERIC(38,18) NOT NULL DEFAULT 0,
    sort_order              INTEGER NOT NULL DEFAULT 0,
    UNIQUE (snapshot_id, award_name)
);

CREATE TABLE IF NOT EXISTS bx_bx_equity_vesting (
    id              UUID PRIMARY KEY,
    snapshot_id     UUID NOT NULL REFERENCES bx_bx_equity_snapshots(id) ON DELETE CASCADE,
    schedule_type   TEXT NOT NULL CHECK (schedule_type IN ('vesting', 'delivery')),
    event_date      DATE NOT NULL,
    award_name      TEXT NOT NULL,
    units           NUMERIC(38,18) NOT NULL,
    sort_order      INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS bx_tax_records (
    id                  UUID PRIMARY KEY,
    dataset_id          UUID NOT NULL REFERENCES bx_approved_datasets(id),
    owner_id            TEXT NOT NULL,
    tax_year            INTEGER NOT NULL CHECK (tax_year BETWEEN 2000 AND 2100),
    fund_id             UUID NULL REFERENCES bx_funds(id),
    document_type       TEXT NOT NULL,
    jurisdiction        TEXT NULL,
    form_type           TEXT NOT NULL,
    partner_reference   TEXT NULL,
    key_totals          JSONB NOT NULL DEFAULT '{}'::jsonb,
    source_document_id  UUID NOT NULL REFERENCES bx_documents(id),
    source_page         INTEGER NOT NULL CHECK (source_page >= 1),
    natural_key         TEXT NOT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, natural_key)
);
CREATE INDEX IF NOT EXISTS idx_bx_tax_records_year_fund
    ON bx_tax_records(owner_id, tax_year, fund_id);

CREATE TABLE IF NOT EXISTS bx_tax_line_items (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    tax_record_id       UUID NOT NULL REFERENCES bx_tax_records(id) ON DELETE CASCADE,
    line_id             TEXT NOT NULL,
    line_box            TEXT NULL,
    line_description    TEXT NOT NULL,
    country_code        TEXT NULL,
    amount              NUMERIC(38,18) NOT NULL,
    sort_order          INTEGER NOT NULL DEFAULT 0,
    UNIQUE (tax_record_id, line_id, line_box)
);

CREATE TABLE IF NOT EXISTS bx_commitments (
    id                  UUID PRIMARY KEY,
    dataset_id          UUID NOT NULL REFERENCES bx_approved_datasets(id),
    owner_id            TEXT NOT NULL,
    fund_id             UUID NOT NULL REFERENCES bx_funds(id),
    as_of_date          DATE NOT NULL,
    amount              NUMERIC(38,18) NOT NULL,
    currency            TEXT NOT NULL DEFAULT 'USD',
    source_document_id  UUID NOT NULL REFERENCES bx_documents(id),
    source_page         INTEGER NOT NULL CHECK (source_page >= 1),
    natural_key         TEXT NOT NULL,
    UNIQUE (owner_id, natural_key)
);

CREATE TABLE IF NOT EXISTS bx_forecasts (
    id                  UUID PRIMARY KEY,
    dataset_id          UUID NOT NULL REFERENCES bx_approved_datasets(id),
    owner_id            TEXT NOT NULL,
    as_of_date          DATE NOT NULL,
    strategy            TEXT NOT NULL,
    amount              NUMERIC(38,18) NOT NULL,
    currency            TEXT NOT NULL DEFAULT 'USD',
    source_document_id  UUID NOT NULL REFERENCES bx_documents(id),
    source_page         INTEGER NOT NULL CHECK (source_page >= 1),
    natural_key         TEXT NOT NULL,
    UNIQUE (owner_id, natural_key)
);

CREATE TABLE IF NOT EXISTS bx_reconciliations (
    id                  UUID PRIMARY KEY,
    dataset_id          UUID NOT NULL REFERENCES bx_approved_datasets(id) ON DELETE CASCADE,
    subject_type        TEXT NOT NULL,
    subject_key         TEXT NOT NULL,
    expected            NUMERIC(38,18) NOT NULL,
    actual              NUMERIC(38,18) NOT NULL,
    difference          NUMERIC(38,18) NOT NULL,
    tolerance           NUMERIC(38,18) NOT NULL,
    status              TEXT NOT NULL CHECK (status IN ('pass', 'exception')),
    source_document_id  UUID NULL REFERENCES bx_documents(id),
    source_document_key TEXT NULL,
    source_page         INTEGER NULL,
    details             JSONB NOT NULL DEFAULT '{}'::jsonb,
    UNIQUE (dataset_id, subject_type, subject_key)
);

-- =============================================================================
-- Staging and review
-- =============================================================================

CREATE TABLE IF NOT EXISTS bx_import_runs (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id            TEXT NOT NULL,
    kind                TEXT NOT NULL CHECK (kind IN ('organize', 'scan', 'extract')),
    status              TEXT NOT NULL CHECK (status IN (
        'queued', 'running', 'complete', 'partial', 'failed', 'cancelled'
    )),
    phase               TEXT NOT NULL,
    inputs              JSONB NOT NULL DEFAULT '{}'::jsonb,
    corpus_root         TEXT NOT NULL,
    corpus_fingerprint  TEXT NULL,
    started_at          TIMESTAMPTZ NULL,
    ended_at            TIMESTAMPTZ NULL,
    counts              JSONB NOT NULL DEFAULT '{}'::jsonb,
    error               TEXT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_bx_import_runs_owner_created
    ON bx_import_runs(owner_id, created_at DESC);

CREATE TABLE IF NOT EXISTS bx_import_run_documents (
    run_id          UUID NOT NULL REFERENCES bx_import_runs(id) ON DELETE CASCADE,
    document_key    TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN (
        'discovered', 'classified', 'extracted', 'imported', 'skipped',
        'duplicate', 'unclassified', 'unreadable', 'failed', 'deferred', 'excluded'
    )),
    reason          TEXT NULL,
    counts          JSONB NOT NULL DEFAULT '{}'::jsonb,
    PRIMARY KEY (run_id, document_key)
);

CREATE TABLE IF NOT EXISTS bx_staged_datasets (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id            TEXT NOT NULL,
    import_run_id       UUID NOT NULL REFERENCES bx_import_runs(id),
    version             INTEGER NOT NULL CHECK (version >= 1),
    status              TEXT NOT NULL CHECK (status IN (
        'draft', 'approved', 'superseded', 'discarded'
    )),
    corpus_fingerprint  TEXT NOT NULL,
    manifest_key        TEXT NOT NULL,
    record_counts       JSONB NOT NULL DEFAULT '{}'::jsonb,
    totals              JSONB NOT NULL DEFAULT '{}'::jsonb,
    approved_at         TIMESTAMPTZ NULL,
    approved_by         TEXT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, version)
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_bx_staged_dataset_approved
    ON bx_staged_datasets(owner_id) WHERE status = 'approved';

CREATE TABLE IF NOT EXISTS bx_staged_documents (
    id                      UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    dataset_id              UUID NOT NULL REFERENCES bx_staged_datasets(id) ON DELETE CASCADE,
    document_key            TEXT NOT NULL,
    report_key              TEXT NOT NULL,
    original_filename       TEXT NOT NULL,
    canonical_filename      TEXT NOT NULL,
    original_relative_path  TEXT NOT NULL,
    organized_relative_path TEXT NOT NULL,
    sha256                  TEXT NOT NULL,
    size_bytes              BIGINT NOT NULL CHECK (size_bytes > 0),
    mime_type               TEXT NOT NULL,
    document_family         TEXT NOT NULL,
    document_date           DATE NULL,
    period_start            DATE NULL,
    period_end              DATE NULL,
    tax_year                INTEGER NULL,
    fund_id                 UUID NULL,
    jurisdiction            TEXT NULL,
    variant                 TEXT NULL,
    rendition_group         TEXT NULL,
    parent_document_key     TEXT NULL,
    classification_confidence NUMERIC(5,4) NULL,
    extraction_status       TEXT NOT NULL CHECK (extraction_status IN (
        'pending', 'parsed', 'unreadable', 'low_confidence'
    )),
    page_count              INTEGER NULL,
    status                  TEXT NOT NULL CHECK (status IN (
        'staged', 'approved', 'excluded', 'exception', 'deferred'
    )),
    reason                  TEXT NULL,
    UNIQUE (dataset_id, document_key)
);

CREATE TABLE IF NOT EXISTS bx_staged_records (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    dataset_id          UUID NOT NULL REFERENCES bx_staged_datasets(id) ON DELETE CASCADE,
    record_type         TEXT NOT NULL,
    natural_key         TEXT NOT NULL,
    payload             JSONB NOT NULL,
    source_document_key TEXT NULL,
    source_page         INTEGER NULL,
    status              TEXT NOT NULL CHECK (status IN (
        'staged', 'exception', 'excluded', 'approved', 'deferred'
    )),
    reason              TEXT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (dataset_id, record_type, natural_key)
);
CREATE INDEX IF NOT EXISTS idx_bx_staged_records_type_status
    ON bx_staged_records(dataset_id, record_type, status);

CREATE TABLE IF NOT EXISTS bx_staged_reconciliations (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    dataset_id          UUID NOT NULL REFERENCES bx_staged_datasets(id) ON DELETE CASCADE,
    subject_type        TEXT NOT NULL,
    subject_key         TEXT NOT NULL,
    expected            NUMERIC(38,18) NOT NULL,
    actual              NUMERIC(38,18) NOT NULL,
    difference          NUMERIC(38,18) NOT NULL,
    tolerance           NUMERIC(38,18) NOT NULL,
    status              TEXT NOT NULL CHECK (status IN ('pass', 'exception')),
    source_document_key TEXT NULL,
    source_page         INTEGER NULL,
    details             JSONB NOT NULL DEFAULT '{}'::jsonb,
    UNIQUE (dataset_id, subject_type, subject_key)
);

CREATE TABLE IF NOT EXISTS bx_review_decisions (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    dataset_id      UUID NOT NULL REFERENCES bx_staged_datasets(id) ON DELETE CASCADE,
    subject_type    TEXT NOT NULL CHECK (subject_type IN ('document', 'record', 'portfolio')),
    subject_key     TEXT NOT NULL,
    decision        TEXT NOT NULL CHECK (decision IN ('approve', 'exclude', 'defer')),
    reason          TEXT NOT NULL,
    decided_by      TEXT NOT NULL,
    decided_at      TIMESTAMPTZ NOT NULL,
    natural_key     TEXT NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (dataset_id, subject_type, subject_key),
    UNIQUE (dataset_id, natural_key)
);

CREATE TABLE IF NOT EXISTS bx_exceptions (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    dataset_id      UUID NOT NULL REFERENCES bx_staged_datasets(id) ON DELETE CASCADE,
    record_id       UUID NULL REFERENCES bx_staged_records(id) ON DELETE CASCADE,
    document_key    TEXT NULL,
    kind            TEXT NOT NULL,
    severity        TEXT NOT NULL CHECK (severity IN ('blocking', 'warning', 'info')),
    message         TEXT NOT NULL,
    details         JSONB NOT NULL DEFAULT '{}'::jsonb,
    status          TEXT NOT NULL CHECK (status IN (
        'open', 'resolved', 'overridden', 'dismissed'
    )),
    resolved_by     TEXT NULL,
    resolved_at     TIMESTAMPTZ NULL,
    resolution      TEXT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_bx_exceptions_dataset_status
    ON bx_exceptions(dataset_id, status);

-- =============================================================================
-- Migration metadata
-- =============================================================================

CREATE TABLE IF NOT EXISTS bx_migration_sets (
    id                  UUID PRIMARY KEY,
    owner_id            TEXT NOT NULL,
    dataset_id          UUID NOT NULL REFERENCES bx_approved_datasets(id),
    package_version     TEXT NOT NULL UNIQUE,
    schema_version      TEXT NOT NULL,
    corpus_fingerprint  TEXT NOT NULL,
    status              TEXT NOT NULL CHECK (status IN (
        'generated', 'applied', 'verified', 'failed', 'superseded'
    )),
    manifest            JSONB NOT NULL,
    generated_at        TIMESTAMPTZ NOT NULL,
    applied_at          TIMESTAMPTZ NULL,
    verified_at         TIMESTAMPTZ NULL,
    error               TEXT NULL
);

CREATE TABLE IF NOT EXISTS bx_migration_files (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    migration_set_id    UUID NOT NULL REFERENCES bx_migration_sets(id) ON DELETE CASCADE,
    ordinal             INTEGER NOT NULL,
    kind                TEXT NOT NULL CHECK (kind IN ('schema', 'seed')),
    relative_path       TEXT NOT NULL,
    plaintext_sha256    TEXT NOT NULL,
    ciphertext_sha256   TEXT NULL,
    size_bytes          BIGINT NOT NULL,
    status              TEXT NOT NULL CHECK (status IN (
        'pending', 'applied', 'verified', 'failed'
    )),
    applied_at          TIMESTAMPTZ NULL,
    UNIQUE (migration_set_id, ordinal, kind)
);

CREATE TABLE IF NOT EXISTS _bx_wealth_seed_migrations (
    package_version     TEXT NOT NULL,
    file_path           TEXT NOT NULL,
    plaintext_sha256    TEXT NOT NULL,
    ciphertext_sha256   TEXT NOT NULL,
    migration_set_id    UUID NULL REFERENCES bx_migration_sets(id),
    applied_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (package_version, file_path)
);

CREATE TABLE IF NOT EXISTS bx_wealth_schema_marker (
    version     TEXT PRIMARY KEY,
    applied_at  TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO bx_wealth_schema_marker(version)
VALUES ('0021')
ON CONFLICT (version) DO NOTHING;
