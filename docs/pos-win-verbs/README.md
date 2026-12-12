# POS WIN verb specs (RT-2107)

Derived from the decompiled POS WIN 6091: `/Users/imac/RE/fpt-smile/decomp/dotnet/ilspy-6091/SMILE_POS_Win-6091.ilspy.cs` (cited as ILSPY). Our own words; no vendor code copied. Line numbers are ILSPY lines.
Status of the dl-agent verbs is in each file ("Agent status").

- [deposit.md](deposit.md): food-court card deposit take and release (MoneyCardTrn 304).
- [foreign-currency.md](foreign-currency.md): cash tender with a second currency (tmpTrn 200, tmpPayment 200/210).
- [gift-card.md](gift-card.md): money card as tender (MoneyCardTrn 301, tmpTrn 720 'GC').
- [member-points.md](member-points.md): MemberPoint earn on close, delete on reopen, balance read; no redeem exists.

Common: tmpTrn TrnSeq comes from `GetRVCSeqNumber 'LastTrn'`; tender batches guard before the first write.
