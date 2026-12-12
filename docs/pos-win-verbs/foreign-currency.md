# Foreign currency payment (thanh toan ngoai te)

Source: ILSPY `frmPayment` 94526-103647; `PostPayment` 101262-101720 (cash branch ~101425-101450); `Add_Pmt` 101026 (same shape in `frmPaymentSimple` 60040); pref rate ~59480.

## Meaning
A cash tender may be given in several currencies. One tmpTrn tender line (TrnCode 200) is the settlement; tmpPayment holds one row per currency handed over, plus change rows.

## Writes (in order)
1. tmpTrn: Add_Trn(TrnCode=200, desc 'Cash Payment', TrnOrg/TrnBase = -pay*BaseDecDiv, TrnPref = -payPref*PrefDecDiv). Returns the TrnSeq (GetRVCSeqNumber 'LastTrn').
2. tmpPayment, one row per non-zero amount: (PaymentNo=GetTrnSeq 'LastPayment', TrnNo=tender TrnSeq, CheckNo, PayTime=GETDATE(), Cashier, pmtCode, PmtApp=1, CrCode, PmtDesc=left 30, PmtRef=left 30, AmountOrg, AmountBase, AmountPref, RVC, Status=1, PYear, PMonth, PDay).
   - base cash given: pmtCode 200, CrCode 1, AmountOrg=AmountBase=base*BaseDecDiv.
   - foreign cash given: pmtCode 200, CrCode=currency, AmountOrg=foreign*that currency DecDiv, AmountBase=its base equivalent*BaseDecDiv.
   - change: pmtCode 210, negative amounts, base change in CrCode 1; foreign change in its currency with AmountBase = -(foreignCashBase + baseCash - payBase - changeBase)*BaseDecDiv.
3. UPDATE tmpInvoice SET PaymentMode.
Rates: CurrencyDef(CrCode, CrSymbol, DecNo, DecDiv); CrCode 1 is base; pref amount = ROUND(base / ExRate, PrefDecNo). ExRateLog is not written by POS WIN.

## Agent status
Base cash and pref amount are already written by `order.tender_add` (batches_money.rs TENDER_ADD). Missing: the per-currency tmpPayment rows (200/210). Spec only; not implemented.

## Known limits (RT-2107 implementation)
Implemented as `order.currency_tender` (`pos.payment.add.currency`); tmpTrn TrnOrg/TrnBase = -pay as specced. Not covered: foreign-currency change (rejected), TrnPref left 0, minimal PaymentMode handling (PType='CASH' lookup, `tender_not_configured`), bootstrap grants not checked.
