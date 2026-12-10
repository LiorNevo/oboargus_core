-- 0025_bx_units_ticker_identifier.sql
--
-- BX Units are Blackstone (BX) common-stock units. Link the BX Wealth
-- corporate-equity asset to the public BX instrument so a market-data load
-- adopts the existing asset instead of creating a second stock asset.

INSERT INTO asset_identifiers (id, asset_id, scheme, value)
SELECT gen_random_uuid(), a.id, 'TICKER:XNYS', 'BX'
FROM assets a
JOIN bx_wealth_assets w ON w.asset_id = a.id
WHERE w.asset_kind = 'bx_units'
ON CONFLICT (scheme, value) DO NOTHING;
