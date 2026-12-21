-- Portfolio allocations: a person's share of existing household holdings.
-- See specs/045-nadav-portfolio-allocation/data-model.md §2.

-- An owner-confirmed allocation share on an import mapping.
ALTER TABLE import_mappings
    ADD COLUMN IF NOT EXISTS share NUMERIC(38,18) NULL;

CREATE TABLE IF NOT EXISTS portfolio_allocations (
    portfolio_id         UUID PRIMARY KEY REFERENCES portfolios(id) ON DELETE CASCADE,
    owner_id             TEXT NOT NULL,
    beneficiary          TEXT NOT NULL,
    kind                 TEXT NOT NULL CHECK (kind IN ('person', 'sub_portfolio')),
    parent_portfolio_id  UUID NULL REFERENCES portfolios(id),
    source_type          TEXT NOT NULL,
    natural_key          TEXT NOT NULL,
    knowledge_at         TIMESTAMPTZ NOT NULL,
    created_at           TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, natural_key),
    CHECK (kind <> 'person' OR parent_portfolio_id IS NULL),
    CHECK (kind <> 'sub_portfolio' OR parent_portfolio_id IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS idx_portfolio_allocations_owner
    ON portfolio_allocations (owner_id, kind);

CREATE TABLE IF NOT EXISTS allocation_holdings (
    id                         UUID PRIMARY KEY,
    owner_id                   TEXT NOT NULL,
    portfolio_id               UUID NOT NULL REFERENCES portfolios(id),
    source_type                TEXT NOT NULL,
    business_unit              TEXT NOT NULL,
    fund_code                  TEXT NOT NULL,
    investment_name            TEXT NOT NULL,
    investment_date            DATE NULL,
    call_date                  DATE NOT NULL,
    household_capital_invested NUMERIC(38,18) NOT NULL,
    holdings_share             NUMERIC(38,18) NOT NULL,
    realized_share             NUMERIC(38,18) NOT NULL,
    source_row                 INTEGER NOT NULL CHECK (source_row >= 2),
    natural_key                TEXT NOT NULL,
    knowledge_at               TIMESTAMPTZ NOT NULL,
    created_at                 TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, natural_key),
    CHECK (holdings_share >= 0 AND holdings_share <= 1),
    CHECK (realized_share >= 0 AND realized_share <= 1)
);
CREATE INDEX IF NOT EXISTS idx_allocation_holdings_portfolio
    ON allocation_holdings (owner_id, portfolio_id);

CREATE TABLE IF NOT EXISTS allocation_datapoints (
    id               UUID PRIMARY KEY,
    owner_id         TEXT NOT NULL,
    holding_id       UUID NOT NULL REFERENCES allocation_holdings(id) ON DELETE CASCADE,
    portfolio_id     UUID NOT NULL REFERENCES portfolios(id),
    kind             TEXT NOT NULL CHECK (kind IN ('valuation', 'contribution', 'realized')),
    effective_date   DATE NOT NULL,
    valid_at         TIMESTAMPTZ NOT NULL,
    known_at         TIMESTAMPTZ NOT NULL,
    household_amount NUMERIC(38,18) NOT NULL,
    share            NUMERIC(38,18) NOT NULL,
    allocated_amount NUMERIC(38,18) NOT NULL,
    currency         TEXT NOT NULL DEFAULT 'USD',
    source_type      TEXT NOT NULL,
    source_row       INTEGER NOT NULL,
    source_column    TEXT NULL,
    natural_key      TEXT NOT NULL,
    source           TEXT NOT NULL,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, natural_key),
    CHECK (allocated_amount = household_amount * share)
);
CREATE INDEX IF NOT EXISTS idx_allocation_datapoints_resolve
    ON allocation_datapoints (owner_id, portfolio_id, kind, valid_at DESC, known_at DESC);
