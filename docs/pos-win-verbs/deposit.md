# Deposit (dat coc) - card deposit on a food-court check

Source: ILSPY `frmCheck.CheckDeposit` 18417-18520; `DepositRelease` 22141-22170; callers at check-out ~21958 and ~17112.

## Meaning
A deposit is held against a money card while a check carries items whose cost (ItemDef.ICost) must be secured. It is a MoneyCardTrn ledger line of type 304, negative when taken, positive when released.

## Reads
- required = SUM(tmpTrn.TrnQty * ItemDef.ICost) for tmpTrn rows with TrnCode=100 joined on ItemCode=ICode, for the check.
- taken = -SUM(MoneyCardTrn.TrnAmount) where TrnType=304 and CheckNo = check.
- Card test: MoneyCardAccount.CreditLimit + SUM(MoneyCardTrn.TrnAmount for the account) - MoneyCardAccount.CardDeposit - shortfall must be > 0, else refuse ("card under limit").

## Writes (in order)
1. If required < taken: release. If required > taken: take shortfall = required - taken.
2. Take: INSERT MoneyCardTrn(TrnType=304, TrnAmount=-shortfall, TrnTime=GETDATE(), TrnDate=POS date, Cashier=clerk, ShiftNo=0, AccountID=card, Notes='Deposit', RVC, CheckNo).
3. Release (also run at check-out before payment): INSERT MoneyCardTrn same columns, TrnAmount=+(taken - keep), Notes='Deposit Release'. Only when taken - keep > 0.
4. If the check total (SUM TrnBase of tmpTrn TrnCode<200) is 0 at check-out, tmpInvoice.PaymentMode='FOC', PaymentInfo=card.

No write to MoneyCardAccount.CardDeposit was found in POS WIN (read only; the "Deposit Cash-In" button of frmMoneyCardAdd, ~36530, tops up through MCard_AddTrn).
Procs: none. Receipt print is outside the DB.

## Agent status
Spec only. Not implemented in dl-agent (see report). Proposed verbs: `moneycard.deposit_take`, `moneycard.deposit_release`, guarded by AccountStatus=0.

## Known limits (RT-2107 implementation)
Implemented as `order.deposit_settle` (`pos.payment.add.deposit`). Not covered: ICost units and scaling unverified, the FOC PaymentMode at zero total, the MoneyCardTrn match is by AccountID (assumption), bootstrap grants not checked.
