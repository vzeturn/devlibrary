# Deposit tender (order.tender_deposit, RT-3816)

The PDA site_sync deposit tender of an open check, written to POS WIN (SMILE_POS). It is not the card deposit of
[deposit.md](deposit.md) (`order.deposit_settle`, MoneyCardTrn 304).

## Wire contract
Command type `order.tender_deposit` (site command spec: Interactive, 3; the command log dedupes a write). Payload:

| field | type | note |
| --- | --- | --- |
| rvc_no | int | RVC of the check |
| check_no | int64 | open check |
| cashier | string | |
| amount | decimal | base currency, in (0, 9999999999] |
| reference | string, optional | at most 50 characters, written to PaymentInfo and Rsv1 |
| trn_code, trn_sub | int, optional | the cloud's settlement code; used when `TransactionCode.TrnType >= 100` |

Answers: Applied with the check and the posted `trn_seq`; Rejected with a reason:
`check_not_found`, `bill_not_open`, `tender_locked`, `tender_not_configured`, `amount_exceeds_due`.

## Rules
- PaymentMode: `UPPER(PMode)='DEPOSIT'` first, else `PNo=31`. No row: `tender_not_configured`.
- TrnCode: the payload's `trn_code` (must exist in TransactionCode with TrnType >= 100), else `PaymentMode.TrnCode`
  (then `ZeroPayment`). A resulting code below 200 is `tender_not_configured`.
- Due is `SUM(tmpTrn.BaseTTL)` of the check; an amount above it is `amount_exceeds_due` and nothing is written.
- Rows as the non-cash branch of `TENDER_ADD`: one tmpTrn line (negative amount, ItemCode/TrnDesc from the mode's PType),
  no tmpPayment, tmpInvoice PaymentMode/PaymentType/PaymentInfo updated, then `UpdateSUMTmpInvoice` / `UpdateTmpInvoice`.

Registry statement: `pos.payment.add.depositTender` (`batches_pos_verbs::TENDER_DEPOSIT`).
