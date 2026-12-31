-- Pay slip uploads attached to household members (spec 051 follow-up).

ALTER TABLE tax_documents DROP CONSTRAINT IF EXISTS tax_documents_document_family_check;
ALTER TABLE tax_documents ADD CONSTRAINT tax_documents_document_family_check CHECK (
    document_family IN (
        'filed_return','form_schedule','w2','pay_slip','1099_composite','k1','k1_summary',
        'ptet_summary','form_1095c','dependent_care','form_529','extension',
        'payment_confirmation','correspondence','out_of_scope','other'
    )
);

ALTER TABLE tax_documents ADD COLUMN IF NOT EXISTS pay_slip_member_key TEXT NULL;
ALTER TABLE tax_documents ADD COLUMN IF NOT EXISTS pay_slip_member_name TEXT NULL;

CREATE INDEX IF NOT EXISTS idx_tax_documents_pay_slip_member
    ON tax_documents(owner_id, document_family, pay_slip_member_key);
