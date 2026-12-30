-- 0035_tax_planning.sql
-- US tax forecasting and return preparation (spec 051).

CREATE TABLE IF NOT EXISTS tax_households (
    id              UUID PRIMARY KEY,
    owner_id        TEXT NOT NULL,
    display_name    TEXT NOT NULL,
    country_code    CHAR(2) NOT NULL DEFAULT 'US',
    state_code      CHAR(2) NOT NULL,
    filing_status   TEXT NOT NULL CHECK (filing_status IN ('single','mfj','mfs','hoh','qss')),
    taxpayer_profile JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, display_name)
);
CREATE INDEX IF NOT EXISTS idx_tax_households_owner ON tax_households(owner_id);

CREATE TABLE IF NOT EXISTS tax_year_profiles (
    id               UUID PRIMARY KEY,
    owner_id         TEXT NOT NULL,
    household_id     UUID NOT NULL REFERENCES tax_households(id) ON DELETE CASCADE,
    tax_year         INTEGER NOT NULL CHECK (tax_year BETWEEN 2000 AND 2100),
    jurisdiction     TEXT NOT NULL CHECK (jurisdiction IN ('federal','NY')),
    filing_status    TEXT NOT NULL CHECK (filing_status IN ('single','mfj','mfs','hoh','qss')),
    residency_status TEXT NOT NULL CHECK (residency_status IN ('resident','nonresident','part_year')),
    address_state    TEXT NULL,
    address_postal   TEXT NULL,
    rule_version     TEXT NOT NULL,
    extension_status TEXT NULL CHECK (extension_status IS NULL OR extension_status IN ('none','filed','accepted')),
    filed_date       DATE NULL,
    status           TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('draft','active','archived')),
    created_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (household_id, tax_year, jurisdiction)
);
CREATE INDEX IF NOT EXISTS idx_tax_year_profiles_owner ON tax_year_profiles(owner_id, tax_year);

CREATE TABLE IF NOT EXISTS tax_ingest_jobs (
    id            UUID PRIMARY KEY,
    owner_id      TEXT NOT NULL,
    household_id  UUID NULL REFERENCES tax_households(id) ON DELETE SET NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('archive_ingest','document_extract','revalidate')),
    status        TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued','running','done','failed')),
    params        JSONB NOT NULL DEFAULT '{}'::jsonb,
    counts        JSONB NOT NULL DEFAULT '{}'::jsonb,
    attempts      INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    error         TEXT NULL,
    started_at    TIMESTAMPTZ NULL,
    ended_at      TIMESTAMPTZ NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_tax_ingest_jobs_owner_status ON tax_ingest_jobs(owner_id, status);
CREATE INDEX IF NOT EXISTS idx_tax_ingest_jobs_status_created ON tax_ingest_jobs(status, created_at);

CREATE TABLE IF NOT EXISTS tax_documents (
    id                   UUID PRIMARY KEY,
    owner_id             TEXT NOT NULL,
    household_id         UUID NOT NULL REFERENCES tax_households(id) ON DELETE CASCADE,
    import_file_id       UUID NOT NULL REFERENCES import_files(id) ON DELETE CASCADE,
    content_sha256       TEXT NOT NULL,
    tax_year             INTEGER NULL CHECK (tax_year IS NULL OR tax_year BETWEEN 2000 AND 2100),
    jurisdiction         TEXT NULL,
    document_family      TEXT NOT NULL CHECK (document_family IN (
                           'filed_return','form_schedule','w2','1099_composite','k1','k1_summary',
                           'ptet_summary','form_1095c','dependent_care','form_529','extension',
                           'payment_confirmation','correspondence','out_of_scope','other')),
    document_subtype     TEXT NULL,
    issuer_name          TEXT NULL,
    issuer_id_masked     TEXT NULL,
    original_filename    TEXT NOT NULL,
    original_relative_path TEXT NULL,
    page_count           INTEGER NULL CHECK (page_count IS NULL OR page_count >= 1),
    extraction_method    TEXT NOT NULL DEFAULT 'text' CHECK (extraction_method IN ('text','ocr','none')),
    extraction_status    TEXT NOT NULL DEFAULT 'pending' CHECK (extraction_status IN (
                           'pending','ocr_pending','ocr_extracted','extracted','needs_review',
                           'manual_entry_required','failed')),
    extraction_confidence NUMERIC(5,4) NULL CHECK (extraction_confidence IS NULL OR (extraction_confidence >= 0 AND extraction_confidence <= 1)),
    ocr_metadata         JSONB NOT NULL DEFAULT '{}'::jsonb,
    supersedes_document_id UUID NULL REFERENCES tax_documents(id) ON DELETE SET NULL,
    version_label        TEXT NULL,
    is_out_of_scope      BOOLEAN NOT NULL DEFAULT FALSE,
    created_at           TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at           TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, content_sha256)
);
CREATE INDEX IF NOT EXISTS idx_tax_documents_owner_year_family ON tax_documents(owner_id, tax_year, document_family);
CREATE INDEX IF NOT EXISTS idx_tax_documents_owner_status ON tax_documents(owner_id, extraction_status);
CREATE INDEX IF NOT EXISTS idx_tax_documents_supersedes ON tax_documents(owner_id, supersedes_document_id);

CREATE TABLE IF NOT EXISTS tax_extracted_fields (
    id                   UUID PRIMARY KEY,
    owner_id             TEXT NOT NULL,
    document_id          UUID NOT NULL REFERENCES tax_documents(id) ON DELETE CASCADE,
    field_key            TEXT NOT NULL,
    field_label          TEXT NOT NULL,
    occurrence           INTEGER NOT NULL DEFAULT 0,
    extracted_value      TEXT NOT NULL,
    amount               NUMERIC(38,18) NULL,
    value_date           DATE NULL,
    confirmed_value      TEXT NULL,
    confirmed_amount     NUMERIC(38,18) NULL,
    status               TEXT NOT NULL DEFAULT 'extracted' CHECK (status IN ('extracted','confirmed','corrected','rejected')),
    extraction_method    TEXT NOT NULL DEFAULT 'text' CHECK (extraction_method IN ('text','ocr','manual')),
    requires_confirmation BOOLEAN NOT NULL DEFAULT FALSE,
    confidence           NUMERIC(5,4) NULL CHECK (confidence IS NULL OR (confidence >= 0 AND confidence <= 1)),
    source_page          INTEGER NULL CHECK (source_page IS NULL OR source_page >= 1),
    source_cell          TEXT NULL,
    source_region        JSONB NULL,
    source_snippet       TEXT NULL,
    confirmed_by         TEXT NULL,
    confirmed_at         TIMESTAMPTZ NULL,
    created_at           TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at           TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (document_id, field_key, occurrence)
);
CREATE INDEX IF NOT EXISTS idx_tax_extracted_fields_owner_doc ON tax_extracted_fields(owner_id, document_id);
CREATE INDEX IF NOT EXISTS idx_tax_extracted_fields_owner_status ON tax_extracted_fields(owner_id, status);

CREATE TABLE IF NOT EXISTS tax_k1_allocations (
    id                   UUID PRIMARY KEY,
    owner_id             TEXT NOT NULL,
    household_id         UUID NOT NULL REFERENCES tax_households(id) ON DELETE CASCADE,
    document_id          UUID NOT NULL REFERENCES tax_documents(id) ON DELETE CASCADE,
    tax_year             INTEGER NOT NULL,
    entity_name          TEXT NOT NULL,
    entity_ein_masked    TEXT NULL,
    fund_code            TEXT NULL,
    box_code             TEXT NOT NULL,
    line_description     TEXT NULL,
    country_code         TEXT NULL,
    passive_classification TEXT NULL,
    amount               NUMERIC(38,18) NULL,
    text_value           TEXT NULL,
    source_page          INTEGER NULL,
    source_cell          TEXT NULL,
    created_at           TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_tax_k1_allocations_owner_year_entity ON tax_k1_allocations(owner_id, tax_year, entity_name);
CREATE INDEX IF NOT EXISTS idx_tax_k1_allocations_document ON tax_k1_allocations(document_id);

CREATE TABLE IF NOT EXISTS tax_income_items (
    id                  UUID PRIMARY KEY,
    owner_id            TEXT NOT NULL,
    household_id        UUID NOT NULL REFERENCES tax_households(id) ON DELETE CASCADE,
    tax_year            INTEGER NOT NULL,
    jurisdiction        TEXT NOT NULL CHECK (jurisdiction IN ('federal','NY')),
    category            TEXT NOT NULL,
    subcategory         TEXT NULL,
    payer_or_entity     TEXT NOT NULL,
    amount              NUMERIC(38,18) NOT NULL,
    currency            CHAR(3) NOT NULL DEFAULT 'USD',
    occurrence          INTEGER NOT NULL DEFAULT 0,
    source_document_id  UUID NULL REFERENCES tax_documents(id) ON DELETE SET NULL,
    source_field_id     UUID NULL REFERENCES tax_extracted_fields(id) ON DELETE SET NULL,
    source_kind         TEXT NOT NULL CHECK (source_kind IN ('extracted','filed_return','forecast_input','manual')),
    status              TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','superseded')),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_tax_income_items_owner_year ON tax_income_items(owner_id, tax_year, jurisdiction, category);

CREATE TABLE IF NOT EXISTS tax_payments (
    id                    UUID PRIMARY KEY,
    owner_id              TEXT NOT NULL,
    household_id          UUID NOT NULL REFERENCES tax_households(id) ON DELETE CASCADE,
    tax_year              INTEGER NOT NULL,
    jurisdiction          TEXT NOT NULL CHECK (jurisdiction IN ('federal','NY')),
    payment_type          TEXT NOT NULL CHECK (payment_type IN ('withholding','estimated','extension','other')),
    payer_or_source       TEXT NOT NULL,
    amount                NUMERIC(38,18) NOT NULL CHECK (amount >= 0),
    paid_date             DATE NULL,
    quarter               SMALLINT NULL CHECK (quarter IS NULL OR quarter BETWEEN 1 AND 4),
    source_document_id    UUID NULL REFERENCES tax_documents(id) ON DELETE SET NULL,
    source_field_id       UUID NULL REFERENCES tax_extracted_fields(id) ON DELETE SET NULL,
    confirmation_reference TEXT NULL,
    status                TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','superseded')),
    created_at            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at            TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_tax_payments_owner_year ON tax_payments(owner_id, tax_year, jurisdiction, payment_type);

CREATE TABLE IF NOT EXISTS tax_return_versions (
    id                 UUID PRIMARY KEY,
    owner_id           TEXT NOT NULL,
    household_id       UUID NOT NULL REFERENCES tax_households(id) ON DELETE CASCADE,
    tax_year           INTEGER NOT NULL,
    jurisdiction       TEXT NOT NULL CHECK (jurisdiction IN ('federal','NY')),
    version_number     INTEGER NOT NULL CHECK (version_number >= 1),
    kind               TEXT NOT NULL CHECK (kind IN ('filed_baseline','draft')),
    status             TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft','needs_review','ready','approved','superseded')),
    parent_version_id  UUID NULL REFERENCES tax_return_versions(id) ON DELETE SET NULL,
    source_document_id UUID NULL REFERENCES tax_documents(id) ON DELETE SET NULL,
    rule_version       TEXT NOT NULL,
    rule_provisional   BOOLEAN NOT NULL DEFAULT FALSE,
    key_totals         JSONB NOT NULL DEFAULT '{}'::jsonb,
    figures            JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_by         TEXT NOT NULL,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    approved_by        TEXT NULL,
    approved_at        TIMESTAMPTZ NULL,
    locked_at          TIMESTAMPTZ NULL,
    superseded_at      TIMESTAMPTZ NULL,
    UNIQUE (household_id, tax_year, jurisdiction, version_number)
);
CREATE INDEX IF NOT EXISTS idx_tax_return_versions_owner_year_status ON tax_return_versions(owner_id, tax_year, jurisdiction, status);

CREATE TABLE IF NOT EXISTS tax_form_lines (
    id                UUID PRIMARY KEY,
    owner_id          TEXT NOT NULL,
    return_version_id UUID NOT NULL REFERENCES tax_return_versions(id) ON DELETE CASCADE,
    form_code         TEXT NOT NULL,
    row_key           TEXT NOT NULL DEFAULT 'main',
    line_code         TEXT NOT NULL,
    label             TEXT NOT NULL,
    value_amount      NUMERIC(38,18) NULL,
    value_text        TEXT NULL,
    provenance_kind   TEXT NOT NULL CHECK (provenance_kind IN ('extracted','calculated','user_entered','filed_baseline')),
    provenance        JSONB NOT NULL DEFAULT '{}'::jsonb,
    validation_status TEXT NOT NULL DEFAULT 'ok' CHECK (validation_status IN ('ok','warning','error')),
    sort_order        INTEGER NOT NULL DEFAULT 0,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (return_version_id, form_code, row_key, line_code)
);
CREATE INDEX IF NOT EXISTS idx_tax_form_lines_version_form ON tax_form_lines(return_version_id, form_code, sort_order);

CREATE TABLE IF NOT EXISTS tax_carryforwards (
    id                       UUID PRIMARY KEY,
    owner_id                 TEXT NOT NULL,
    household_id             UUID NOT NULL REFERENCES tax_households(id) ON DELETE CASCADE,
    jurisdiction             TEXT NOT NULL CHECK (jurisdiction IN ('federal','NY')),
    carryforward_type        TEXT NOT NULL CHECK (carryforward_type IN (
                               'capital_loss','foreign_tax_credit','passive_loss','investment_interest',
                               'qbi_loss','charitable','basis_loss','at_risk_loss','other')),
    origin_tax_year          INTEGER NOT NULL,
    source_return_version_id UUID NULL REFERENCES tax_return_versions(id) ON DELETE SET NULL,
    amount_generated         NUMERIC(38,18) NOT NULL CHECK (amount_generated >= 0),
    amount_used              NUMERIC(38,18) NOT NULL DEFAULT 0 CHECK (amount_used >= 0),
    amount_remaining         NUMERIC(38,18) NOT NULL CHECK (amount_remaining >= 0),
    expires_after_year       INTEGER NULL,
    note                     TEXT NULL,
    created_at               TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at               TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CHECK (amount_remaining = amount_generated - amount_used)
);
CREATE INDEX IF NOT EXISTS idx_tax_carryforwards_owner ON tax_carryforwards(owner_id, household_id, jurisdiction, carryforward_type, origin_tax_year);

CREATE TABLE IF NOT EXISTS tax_forecast_scenarios (
    id                   UUID PRIMARY KEY,
    owner_id             TEXT NOT NULL,
    household_id         UUID NOT NULL REFERENCES tax_households(id) ON DELETE CASCADE,
    tax_year             INTEGER NOT NULL,
    name                 TEXT NOT NULL,
    horizon_years        INTEGER NOT NULL DEFAULT 5 CHECK (horizon_years = 5),
    base_return_version_id UUID NULL REFERENCES tax_return_versions(id) ON DELETE SET NULL,
    assumptions          JSONB NOT NULL DEFAULT '[]'::jsonb,
    status               TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','archived')),
    created_by           TEXT NOT NULL,
    created_at           TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at           TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, household_id, tax_year, name)
);
CREATE INDEX IF NOT EXISTS idx_tax_forecast_scenarios_owner_year_status ON tax_forecast_scenarios(owner_id, tax_year, status);

CREATE TABLE IF NOT EXISTS tax_forecast_runs (
    id                 UUID PRIMARY KEY,
    owner_id           TEXT NOT NULL,
    scenario_id        UUID NOT NULL REFERENCES tax_forecast_scenarios(id) ON DELETE CASCADE,
    run_version        INTEGER NOT NULL CHECK (run_version >= 1),
    horizon_start_year INTEGER NOT NULL,
    horizon_end_year   INTEGER NOT NULL,
    rule_version       TEXT NOT NULL,
    rule_provisional   BOOLEAN NOT NULL DEFAULT FALSE,
    input_fingerprint  TEXT NOT NULL,
    result             JSONB NOT NULL,
    computed_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (scenario_id, run_version)
);
CREATE INDEX IF NOT EXISTS idx_tax_forecast_runs_owner_scenario ON tax_forecast_runs(owner_id, scenario_id, computed_at DESC);

CREATE TABLE IF NOT EXISTS tax_review_items (
    id                  UUID PRIMARY KEY,
    owner_id            TEXT NOT NULL,
    household_id        UUID NOT NULL REFERENCES tax_households(id) ON DELETE CASCADE,
    tax_year            INTEGER NULL,
    jurisdiction        TEXT NULL,
    return_version_id   UUID NULL REFERENCES tax_return_versions(id) ON DELETE CASCADE,
    forecast_scenario_id UUID NULL REFERENCES tax_forecast_scenarios(id) ON DELETE CASCADE,
    document_id         UUID NULL REFERENCES tax_documents(id) ON DELETE CASCADE,
    code                TEXT NOT NULL,
    severity            TEXT NOT NULL CHECK (severity IN ('blocking','warning','info')),
    message             TEXT NOT NULL,
    entity_ref          JSONB NOT NULL DEFAULT '{}'::jsonb,
    assigned_to         TEXT NULL,
    comments            JSONB NOT NULL DEFAULT '[]'::jsonb,
    status              TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open','resolved','acknowledged')),
    resolution_note     TEXT NULL,
    resolved_by         TEXT NULL,
    resolved_at         TIMESTAMPTZ NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_tax_review_items_owner_return ON tax_review_items(owner_id, return_version_id, status, severity);
CREATE INDEX IF NOT EXISTS idx_tax_review_items_owner_forecast ON tax_review_items(owner_id, forecast_scenario_id, status);
CREATE INDEX IF NOT EXISTS idx_tax_review_items_owner_doc ON tax_review_items(owner_id, document_id);

CREATE TABLE IF NOT EXISTS tax_filing_packages (
    id                UUID PRIMARY KEY,
    owner_id          TEXT NOT NULL,
    return_version_id UUID NOT NULL REFERENCES tax_return_versions(id) ON DELETE CASCADE,
    format            TEXT NOT NULL CHECK (format IN ('html','json')),
    content_sha256    TEXT NOT NULL,
    manifest          JSONB NOT NULL DEFAULT '{}'::jsonb,
    status            TEXT NOT NULL DEFAULT 'current' CHECK (status IN ('current','superseded')),
    generated_by      TEXT NOT NULL,
    generated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (return_version_id, format, content_sha256)
);
CREATE INDEX IF NOT EXISTS idx_tax_filing_packages_owner_version ON tax_filing_packages(owner_id, return_version_id);

CREATE TABLE IF NOT EXISTS tax_efile_handoffs (
    id                UUID PRIMARY KEY,
    owner_id          TEXT NOT NULL,
    return_version_id UUID NOT NULL REFERENCES tax_return_versions(id) ON DELETE CASCADE,
    jurisdiction      TEXT NOT NULL CHECK (jurisdiction IN ('federal','NY')),
    format            TEXT NOT NULL CHECK (format IN ('mef_xml','ny_efile_xml')),
    schema_version    TEXT NOT NULL,
    rule_version      TEXT NOT NULL,
    content_sha256    TEXT NOT NULL,
    manifest          JSONB NOT NULL DEFAULT '{}'::jsonb,
    validation_status TEXT NOT NULL CHECK (validation_status IN ('valid','invalid')),
    validation_errors JSONB NOT NULL DEFAULT '[]'::jsonb,
    generated_by      TEXT NOT NULL,
    generated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (return_version_id, format, content_sha256)
);
CREATE INDEX IF NOT EXISTS idx_tax_efile_handoffs_owner_version ON tax_efile_handoffs(owner_id, return_version_id);

CREATE TABLE IF NOT EXISTS tax_audit_events (
    id             UUID PRIMARY KEY,
    owner_id       TEXT NOT NULL,
    household_id   UUID NULL REFERENCES tax_households(id) ON DELETE SET NULL,
    actor_owner_id TEXT NOT NULL,
    event_type     TEXT NOT NULL,
    entity_type    TEXT NOT NULL,
    entity_id      UUID NULL,
    summary        TEXT NOT NULL,
    metadata       JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_tax_audit_events_owner_created ON tax_audit_events(owner_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_tax_audit_events_owner_entity ON tax_audit_events(owner_id, entity_type, entity_id);

-- Guard approved return versions and their lines against mutation.
CREATE OR REPLACE FUNCTION tax_guard_return_version_mutation() RETURNS TRIGGER AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF OLD.status IN ('approved','superseded') THEN
            RAISE EXCEPTION 'approved or superseded tax return versions cannot be deleted';
        END IF;
        RETURN OLD;
    END IF;
    IF OLD.status = 'superseded' THEN
        RAISE EXCEPTION 'superseded tax return versions are immutable';
    END IF;
    IF OLD.status = 'approved' THEN
        IF NEW.status = 'superseded'
           AND NEW.tax_year = OLD.tax_year
           AND NEW.jurisdiction = OLD.jurisdiction
           AND NEW.household_id = OLD.household_id
           AND NEW.owner_id = OLD.owner_id
           AND NEW.version_number = OLD.version_number
           AND NEW.kind = OLD.kind
           AND NEW.parent_version_id IS NOT DISTINCT FROM OLD.parent_version_id
           AND NEW.source_document_id IS NOT DISTINCT FROM OLD.source_document_id
           AND NEW.rule_version = OLD.rule_version
           AND NEW.rule_provisional = OLD.rule_provisional
           AND NEW.key_totals = OLD.key_totals
           AND NEW.figures = OLD.figures
           AND NEW.created_by = OLD.created_by
           AND NEW.approved_by IS NOT DISTINCT FROM OLD.approved_by
           AND NEW.approved_at IS NOT DISTINCT FROM OLD.approved_at
           AND NEW.locked_at IS NOT DISTINCT FROM OLD.locked_at THEN
            RETURN NEW;
        END IF;
        RAISE EXCEPTION 'approved tax return versions are immutable except transition to superseded';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_tax_return_versions_guard ON tax_return_versions;
CREATE TRIGGER trg_tax_return_versions_guard
BEFORE UPDATE OR DELETE ON tax_return_versions
FOR EACH ROW EXECUTE FUNCTION tax_guard_return_version_mutation();

CREATE OR REPLACE FUNCTION tax_guard_form_line_mutation() RETURNS TRIGGER AS $$
DECLARE
    parent_status TEXT;
BEGIN
    SELECT status INTO parent_status FROM tax_return_versions
    WHERE id = COALESCE(NEW.return_version_id, OLD.return_version_id);
    IF parent_status IN ('approved','superseded') THEN
        RAISE EXCEPTION 'lines of approved or superseded tax return versions are immutable';
    END IF;
    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_tax_form_lines_guard ON tax_form_lines;
CREATE TRIGGER trg_tax_form_lines_guard
BEFORE INSERT OR UPDATE OR DELETE ON tax_form_lines
FOR EACH ROW EXECUTE FUNCTION tax_guard_form_line_mutation();

CREATE OR REPLACE FUNCTION tax_guard_efile_handoff() RETURNS TRIGGER AS $$
DECLARE
    parent_status TEXT;
BEGIN
    SELECT status INTO parent_status FROM tax_return_versions WHERE id = NEW.return_version_id;
    IF parent_status <> 'approved' THEN
        RAISE EXCEPTION 'e-file handoffs require an approved return version';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_tax_efile_handoffs_guard ON tax_efile_handoffs;
CREATE TRIGGER trg_tax_efile_handoffs_guard
BEFORE INSERT OR UPDATE ON tax_efile_handoffs
FOR EACH ROW EXECUTE FUNCTION tax_guard_efile_handoff();
