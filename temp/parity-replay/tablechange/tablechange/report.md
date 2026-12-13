# Parity oracle diff

- A: `pda_sync_replay_83eb9b30f471_ra`
- B: `pda_sync_replay_83eb9b30f471_rb`
- Result: **different** (10 difference(s) in 425 compared table(s), 11 ignored)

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
| dbo.TableList | 4 | 4 | 1 | 1 | 0 | 0 |
| dbo.TmpInvoice | 2 | 2 | 0 | 0 | 1 | 0 |
| dbo.TmpTaxTable | 2 | 2 | 0 | 0 | 1 | 0 |
| dbo.tmpTrnInfo | 3 | 3 | 3 | 3 | 0 | 0 |

### dbo.TableList

- missing in B: `TableNum="T02", TableType="0", TableArea=1, Description="Table 2", RVC=1, TableStatus=0, LastChangedBy=null, TableGroup=null, GrpOrder=null, ShowBookBeforeMin=null, IsActive=true`: TableNum="T02", TableType="0", TableArea=1, Description="Table 2", RVC=1, TableStatus=0, LastChangedBy=null, TableGroup=null, GrpOrder=null, ShowBookBeforeMin=null, IsActive=true
- extra in B: `TableNum="T02", TableType="0", TableArea=1, Description="Table 2", RVC=1, TableStatus=1, LastChangedBy=null, TableGroup=null, GrpOrder=null, ShowBookBeforeMin=null, IsActive=true`: TableNum="T02", TableType="0", TableArea=1, Description="Table 2", RVC=1, TableStatus=1, LastChangedBy=null, TableGroup=null, GrpOrder=null, ShowBookBeforeMin=null, IsActive=true

### dbo.TmpInvoice

- changed `CheckNo=100000001`: FolioNum: 0 -> null

### dbo.TmpTaxTable

- changed `TCheckNo=100000001`: BillNo: "" -> null; Nationality: "" -> null; PassportNo: "" -> null

### dbo.tmpTrnInfo

- missing in B: `CheckNo=100000001, TrnNo=100000001, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000001, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000001, TrnNo=100000003, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000003, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- missing in B: `CheckNo=100000002, TrnNo=100000005, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000002, TrnNo=100000005, PToCheck=null, PToOrder=null, POrderPrinter=null, Void=null, OrderQty=null, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000001, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000001, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000001, TrnNo=100000003, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000001, TrnNo=100000003, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
- extra in B: `CheckNo=100000002, TrnNo=100000005, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null`: CheckNo=100000002, TrnNo=100000005, PToCheck=false, PToOrder=true, POrderPrinter=null, Void=false, OrderQty=1.00, ChkQty=1.00, IsDone=null, OrderHold=null, KdsAcceptedBy=null
