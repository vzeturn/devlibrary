# Member points (diem thanh vien)

Source: ILSPY `mdlMain.ProcessMbrPoint` ~162841-162960; callers ~163645 (close) and ~164090 (reopen, bReOpen=true); balance in `frmMemberInfo` ~86497; DDL ~159484-159493, PaymentMode.MbrPoint ~159748.

## Earn (on close)
- Base: tmpInvoice joined to PaymentMode where PaymentMode.MbrPoint=1. Amount = (SubTotal + Discount [+ SurCharge if global point-includes-surcharge]) / BaseDecDiv. Skip when MemberID blank or amount 0.
- Policy: MemberList M join MBRPointPolicy P on M.MemberType=P.MType, IsCancel=0, now between ValidFrom and ValidTo, PType='POS', MemberSubID=0, MemberID. Points = ROUND(amount / P.Amount * P.Point, 2). A zero in either policy value is refused ("Invalid point configuration").
- INSERT MemberPoint(PType=0, PApp='POS', RefNo=check no, MemberID, Amount, Point, UserID=clerk, PTime=GETDATE(), PDate, PDesc='Point added from POS Invoice', isQPoint=1, HotelID). Table lives in the member DB (<gMemberData>).

## Reopen
DELETE MemberPoint where PApp='POS' and PType=0 and RefNo=check.

## Balance read
SELECT SUM(Point) FROM MemberPoint WHERE MemberID.

## Redeem
POS WIN has no redeem/spend write (searched). Gap: nothing to port.

## Agent status
Earn and reopen delete exist in CHECK_CLOSE / reopen (batches_money.rs, batches_folio.rs). Balance read not yet a verb. Spec only.

## Known limits (RT-2107 implementation)
Implemented as read-only `member.points_balance` (`pos.payment.get.memberPoints`). Redeem does not exist in POS WIN (nothing to port); earn stays in CHECK_CLOSE. MemberList columns (MemberID, MemberSubID) unverified; bootstrap grants not checked.

## Points as a tender (RT-3050 / RT-2975)
Still no points redeem write in POS WIN. A points payment is a store PaymentMode row (PType e.g. POINTS, own TrnCode) posted by the existing `order.tender_add`; the pda-order cloud ledger (app.member_point_entries) owns the balance. No new verb or SQL. Live test: `a_member_points_tender_posts_the_store_points_mode_with_the_member_as_the_reference` (commands_store_tenders_sql.rs).
