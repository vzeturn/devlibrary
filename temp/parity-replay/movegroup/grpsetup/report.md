# Parity oracle diff

- A: `pda_sync_replay_f0e745acd029_ra`
- B: `pda_sync_replay_f0e745acd029_rb`
- Result: **different** (22 difference(s) in 425 compared table(s), 11 ignored)

## Rules

| kind | match | reason |
|---|---|---|
| ignore_table | Pda_* | agent-only journal tables; POS WIN never writes them |
| ignore_column | *Time | wall clock of the run (OpenTime/CloseTime/sTime/...): A and B run seconds apart |
| ignore_column | *Date | wall clock of the run (TrnDate/PayDate/...): A and B run seconds apart |
| ignore_column | UpdateTime | wall clock of the run |
| ignore_table | CheckOpenLog | PDA lock row of the open check (OpenPC NTPDA); POS WIN does not write it on these paths (agent order.check_open lock, ADR 0182 order residue) |
| ignore_table | PDASendOrder | PDA send queue row of order.send; POS WIN prints the order itself (PrintOrder 170758; ADR 0182 order residue) |
| ignore_column | VoidTrn.StsCode3 | void time as text (GetDate() into a varchar, spec V5): wall clock of the run |
| ignore_column | WSID | workstation name: the agent writes 'NTPDA', the replay runs as workstation '1' (mdlMain.CreateNewCheck 163060) |
| trim | * | char(n) padding: POS WIN and the agent write the same text into fixed-width columns |

## Tables

| table | rows A | rows B | missing | extra | changed | columns |
|---|---|---|---|---|---|---|
| dbo.TmpTrn | 9 | 9 | 0 | 0 | 4 | 0 |
| dbo.tmpTrnInfo | 9 | 9 | 9 | 9 | 0 | 0 |

### dbo.TmpTrn

- changed `TrnSeq=100000007`: Rsv2: "" -> null
- changed `TrnSeq=100000008`: Rsv2: "" -> null
- changed `TrnSeq=100000009`: Rsv2: "" -> null
- changed `TrnSeq=100000010`: Rsv2: "" -> null

### dbo.tmpTrnInfo

- missing in B: `CheckNo=100000001, TrnNo=100000001, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000001, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000001, TrnNo=100000003, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000003, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000001, TrnNo=100000007, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000007, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000001, TrnNo=100000008, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000008, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000001, TrnNo=100000009, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=2.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000009, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=2.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000001, TrnNo=100000010, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=0.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000010, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=0.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000001, TrnNo=100000012, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000012, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000001, TrnNo=100000014, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000014, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000002, TrnNo=100000005, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000002, TrnNo=100000005, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000001, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000001, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000003, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000003, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000007, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000007, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000008, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000008, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000009, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=2.00, ChkQty=2.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000009, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=2.00, ChkQty=2.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000010, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=0.00, ChkQty=0.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000010, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=0.00, ChkQty=0.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000012, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000012, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000014, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000014, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000002, TrnNo=100000005, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000002, TrnNo=100000005, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
