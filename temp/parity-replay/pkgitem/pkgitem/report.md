# Parity oracle diff

- A: `pda_sync_replay_0b78f8ac6710_ra`
- B: `pda_sync_replay_0b78f8ac6710_rb`
- Result: **different** (15 difference(s) in 425 compared table(s), 11 ignored)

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
| dbo.Para | 5 | 5 | 1 | 1 | 0 | 0 |
| dbo.TmpInvoice | 1 | 1 | 0 | 0 | 1 | 0 |
| dbo.TmpTrn | 4 | 4 | 0 | 0 | 4 | 0 |
| dbo.tmpTrnInfo | 4 | 4 | 4 | 4 | 0 | 0 |

### dbo.Para

- missing in B: `ParaName="LastTrn", ParaStr="4", ParaType=null, ParaDesc=null, RVC=1, Status=null`: ParaName="LastTrn", ParaStr="4", ParaType=null, ParaDesc=null, RVC=1, Status=null
- extra in B: `ParaName="LastTrn", ParaStr="5", ParaType=null, ParaDesc=null, RVC=1, Status=null`: ParaName="LastTrn", ParaStr="5", ParaType=null, ParaDesc=null, RVC=1, Status=null

### dbo.TmpInvoice

- changed `CheckNo=100000001`: TotalPref: 0 -> 40000; ISubR: 0.00 -> 40000.00; ITotalR: 0.00 -> 40000.00

### dbo.TmpTrn

- changed `TrnSeq=100000001`: BaseTTL: null -> 40000; TrnBase: null -> 40000; TrnPref: null -> 40000; SubR: null -> 40000.00; SrcR: null -> 0.00; STaxR: null -> 0.00; TaxR: null -> 0.00; TotalR: null -> 40000.00; Rsv2: "" -> null
- changed `TrnSeq=100000002`: BaseTTL: null -> 25000; TrnBase: null -> 25000; TrnPref: null -> 25000; SubR: null -> 25000.00; SrcR: null -> 0.00; STaxR: null -> 0.00; TaxR: null -> 0.00; TotalR: null -> 25000.00; Rsv2: "" -> null
- changed `TrnSeq=100000003`: BaseTTL: null -> 20000; TrnBase: null -> 20000; TrnPref: null -> 20000; SubR: null -> 20000.00; SrcR: null -> 0.00; STaxR: null -> 0.00; TaxR: null -> 0.00; TotalR: null -> 20000.00; Rsv2: "" -> null
- changed `TrnSeq=100000004`: BaseTTL: null -> -45000; TrnBase: null -> -45000; TrnPref: null -> -45000; SubR: null -> -45000.00; SrcR: null -> 0.00; STaxR: null -> 0.00; TaxR: null -> 0.00; TotalR: null -> -45000.00; Rsv2: "" -> null

### dbo.tmpTrnInfo

- missing in B: `CheckNo=100000001, TrnNo=100000001, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000001, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000001, TrnNo=100000002, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000002, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000001, TrnNo=100000003, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=2.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000003, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=2.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000001, TrnNo=100000004, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=0.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000004, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=0.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000001, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000001, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000002, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000002, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000003, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=2.00, ChkQty=2.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000003, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=2.00, ChkQty=2.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000004, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=0.00, ChkQty=0.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000004, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=0.00, ChkQty=0.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
