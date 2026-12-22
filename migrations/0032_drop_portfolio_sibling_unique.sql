-- 0032_drop_portfolio_sibling_unique.sql
--
-- Sibling-name uniqueness is enforced by the unified tree write service and
-- legacy allocation repair flows must be able to recreate a missing
-- classification without colliding with an older row.

DROP INDEX IF EXISTS uq_portfolios_parent_name;
