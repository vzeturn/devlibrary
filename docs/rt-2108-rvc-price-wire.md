# RT-2108: master.upsert entity `rvc_item_price` (outlet item price)

Agent: dl-agent-pda-sync (`commands/master/menu.rs` `RVC_ITEM_PRICE`, allow-listed in `entities.rs`).

## Store table
`SMILE_POS.dbo.RVCItem`: the per-outlet item row POS WIN reads (`sqRVCItem`: `Select * from RVCItem where RVC=`). Its sync catalog entry is `RVCItem` -> `app.rvc_items`, keys `(RVC, ItemCode)` -> `(rvc_no, item_code)`, `hash_columns: all-columns`.

| Vendor column | Cloud mirror (`app.rvc_items`) | Writable by `rvc_item_price` |
|---|---|---|
| RVC | rvc_no | key |
| ItemCode | item_code | key |
| Price | price | yes |
| WPrice | not mapped (catalog `unmapped_vendor_columns`) | yes |
| PrintName (TCVN3) | show_name | no |
| Active | is_active | no |
| Status, OpenPrice, OpenItem | not mapped | no |

## Wire
Command `master.upsert`, payload `MasterUpsertPayload`:

```json
{"entity":"rvc_item_price","key":"25:CF01","fields":{"Price":"45000"},"expected_hash":"<row hash of the mirror row>","actor":"admin-1"}
```

- `key`: `"<rvc>:<ItemCode>"`; the RVC is an integer and the ItemCode is at most 30 characters.
- `fields`: `Price` and/or `WPrice`, given as a decimal string of whole units (no decimals, from 0 to 999999999999, the same rule as `item.Price`). A field you leave out keeps the store value (`keeps_missing`).
- `expected_hash` is required, because the entity is update only. A create (no hash) is refused with `master_create_unsupported`.
- The result `MasterUpsertResult` is `{"entity":"rvc_item_price","key":"25:CF01","row_hash":"..."}`. The `row_hash` it returns is the hash the next capture mirrors.

Statement: `UPDATE dbo.RVCItem SET Price = COALESCE(@Price, Price), WPrice = COALESCE(@WPrice, WPrice) WHERE RVC = @Rvc AND ItemCode = @Key;`

## Refusals
| Case | Reason |
|---|---|
| The row changed since the editor read it (any column, including a POS edit) | `master_changed` |
| No such row | `master_row_not_found` |
| A field other than Price/WPrice | `master_field_not_allowed` |
| No `expected_hash` (a create) | `master_create_unsupported` |
| A decimal, negative or non-numeric price | `invalid_payload: ...` |

## Grants
Script `110_master_grants.sql` grants `UPDATE ON dbo.RVCItem (Price)` and `(WPrice)` to `pda_sync`, each only when the column exists. There is no INSERT and no DELETE. The `MasterGrants` exists check lists both columns, so the self-repair re-runs 110 on a store that lacks them.

## Not verified
- The vendor column types of `RVCItem.Price`/`WPrice`. The test models them as `numeric(16,0)`, like `ItemDef.Price`. If a store keeps decimals there, for example for a foreign-currency item, the cloud can only send whole units.
- The precedence between `RVCItem.Price` and `ItemDef.Price` in POS WIN, and what `WPrice` is used for: neither is read from the IL.
- Nothing has run against a real store.
