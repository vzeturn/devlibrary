# Gift card (the money card as tender)

Source: ILSPY `frmMoneyCardPay` 49980-51653 (`cmdOK_Click` ~51500-51560); `mdlMoneyCard` 165317+ (`LocalGetAccountBalance` 165688, `LocalAddTrn` 165741, `LocalVoidPOSTrn` 165787); `frmCheck.MoneyCardPay` 21910; auto-create ~165900.

## Reads
MoneyCardAccount(AccountID, AccountStatus<9) by CardID; balance = SUM(MoneyCardTrn.TrnAmount) by AccountID.

## Guards
Card found; balance > 0; amount != 0; amount <= balance; amount <= bill due; negative amount is a void and needs a reason and authorizing clerk (stored as 'authClerk|reason' in the tender's status). Before paying, any deposit is released (see deposit.md). A card number starting with ROOM goes to room charge instead.

## Writes (in order)
1. INSERT MoneyCardTrn(TrnType=301, RVC, CheckNo, Notes=tender TrnSeq (text), TrnAmount=-amount, TrnTime=GETDATE(), TrnDate=POS date, Cashier, ShiftNo=meal period, AccountID); the identity is read back.
2. tmpTrn tender line: TrnCode 720, ItemCode 'GC', TrnDesc = (note or GlobPara MCardName, default 'Gift Card') + ' *' + last 4 of the card, amount = -amount*BaseDecDiv in org/base.
3. If amount = balance and GlobPara MCardCOZeroBal=1: MoneyCardAccount check-out.
Void of a POS line (LocalVoidPOSTrn): reads the original MoneyCardTrn by RVC/CheckNo/Notes, INSERTs the opposite amount with VoidID=original id.

## Agent status
issue/topup/balance exist (money_card.rs). Tender (301 + 720) not implemented. Spec only.

## Known limits (RT-2107 implementation)
Implemented as `order.giftcard_tender` (`pos.payment.add.giftCard`). Not covered: void path (negative amount), tmpPayment row (the spec lists none), and the bootstrap grants for the new writes were not checked.
