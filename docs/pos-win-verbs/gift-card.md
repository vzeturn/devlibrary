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

## order.tender_giftcard (RT-3818)
The PDA's name for the same tender. `order.tender_giftcard` is an alias of `order.giftcard_tender`: the same batch and statement (`pos.payment.add.giftCard`), no new SQL. The repo, PROTOCOL and the RT-2974 design name no verb for it (the RT text says "vd order.tender_moneycard"); the brief's name is used (A1).
Payload (snake_case JSON): `rvc_no`, `check_no`, `cashier`, `card_id`, `amount`, optional `reference` (at most 40 characters, written as the tender's note, i.e. the TrnDesc prefix). Writes one `tmpTrn` 720 'GC' line and one `MoneyCardTrn` 301 (the balance decreases by the amount). Refusals write 0 rows: `giftcard_insufficient` (amount over the card balance), `giftcard_no_balance`, `giftcard_over_due`, `moneycard_not_found`, `moneycard_not_active`, `giftcard_is_room`, `tender_locked`, `check_not_found`, `bill_not_open`. A replay of the same command id is answered from the command log (one write). Advertised in the heartbeat as an Interactive verb (3 attempts).
