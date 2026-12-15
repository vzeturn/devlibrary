//! RT-1432: the bundle carries the shared SA_ layer ahead of the procedures. RT-2018: the Check-In bill procedure
//! is the .NET agent's again (per-line keys for srCI_InformationBillItems), so it no longer reads that layer.
//! RT-2111: catalog v7 adds the bill line Note and the folio's CompanyName and GuestAddress.

use dl_agent_arrival::agent::installer;

#[test]
fn bundle_installs_the_sa_layer_before_the_procedures() {
    let b = installer::bundle();
    let first_create = b
        .batches
        .iter()
        .position(|x| x.sql.contains("CREATE FUNCTION dbo.SA_TrnCode_Resolve"))
        .expect("SA_TrnCode_Resolve batch");
    let bill = b
        .batches
        .iter()
        .position(|x| {
            x.sql
                .contains("CREATE PROCEDURE dbo.srCI_InformationBill\n")
        })
        .expect("bill procedure batch");
    assert!(first_create < bill);
}

fn bill_batch() -> String {
    installer::bundle()
        .batches
        .iter()
        .find(|x| {
            x.sql
                .contains("CREATE PROCEDURE dbo.srCI_InformationBill\n")
        })
        .expect("bill procedure batch")
        .sql
        .clone()
}

/// RT-2018: srCI_InformationBill is the .NET agent's procedure (src/MM.Arrival.Agent/Pms/pms-procedures.sql):
/// one row per folio line with the line's key, code and breakdown, so the cloud can ask srCI_InformationBillItems
/// for a line's detail (restaurant check, minibar) the same way on both agents. Replaces the RT-1432/RT-1484 checks
/// (bill read through SA_FolioBill + SA_TrnCode_Resolve), which listed a POS charge as its items inside the bill and
/// returned no LineKey, so the cloud could not attach the detail on dl.
#[test]
fn bill_procedure_returns_the_dotnet_column_set() {
    let sql = bill_batch();
    let select = &sql[sql.rfind("    SELECT\n").expect("final select")..];
    let cols: Vec<&str> = [
        "FT.FolioNum,",
        "AS BalanceCode",
        "AS Amount",
        "AS Qty",
        "AS UnitPrice",
        "AS TransDate",
        "AS Description",
        "AS RefNo",
        "AS LineKey",
        "AS TransactionCode",
        "AS SubAmount",
        "AS ServiceCharge",
        "AS Tax",
        "AS TransactionGroup",
    ]
    .into_iter()
    .filter(|c| !select.contains(c))
    .collect();
    assert!(cols.is_empty(), "missing bill columns: {cols:?}");
    assert!(!sql.contains("dbo.SA_FolioBill("));
}

/// RT-2012 (.NET side): the code table is read once per distinct (code, sub code) of the bill, never per line.
#[test]
fn bill_procedure_reads_the_code_table_once_per_distinct_code() {
    let sql = bill_batch();
    assert!(sql.contains("SELECT DISTINCT FT.CodeKey, FT.SubKey FROM #bl FT"));
    assert_eq!(
        sql.matches("dbo.TransactionCode T WITH (NOLOCK)").count(),
        1
    );
    assert_eq!(
        sql.matches("dbo.FolioTransaction FT WITH (NOLOCK)").count(),
        1
    );
}

/// RT-2012: FolioTransaction.FolioNum is a varchar. The bill function must compare it with text (a decimal
/// parameter would convert the column on every row and scan the table, ~10 s on a 776k-line demo), read each step
/// once, and touch the POS database only when a folio line carries a check number.
#[test]
fn folio_bill_function_is_sargable_and_reads_pos_only_when_needed() {
    let b = installer::bundle();
    let func = b
        .batches
        .iter()
        .find(|x| x.sql.contains("dbo.SA_FolioBill(@FolioNum decimal(18,0)"))
        .expect("SA_FolioBill batch");
    let sql = &func.sql;
    assert!(sql.contains("RETURNS @out TABLE"));
    assert!(sql.contains("f.FolioNum = @fn"));
    assert!(!sql.contains("f.FolioNum = @FolioNum"));
    let guard = sql
        .find("IF EXISTS (SELECT 1 FROM @ftc)")
        .expect("POS guard");
    let trn = sql.find(".dbo.Trn t WITH").expect("POS read");
    assert!(
        guard < trn,
        "the Trn read sits behind the check-number guard"
    );
    assert_eq!(
        sql.matches(".dbo.Trn t WITH").count(),
        1,
        "Trn is read once"
    );
}

fn proc_batch(name: &str) -> String {
    let head = format!("CREATE PROCEDURE dbo.{name}\n");
    installer::bundle()
        .batches
        .iter()
        .find(|x| x.sql.contains(&head))
        .unwrap_or_else(|| panic!("{name} batch"))
        .sql
        .clone()
}

/// RT-2111: catalog v7 of the .NET agent (azolo-checkinonline 9d328947, RT-2091). Each bill line carries its remark
/// (FolioTransaction.Comment, TCVN-3 decoded, empty as NULL) as `Note`, the last column of the final select.
#[test]
fn bill_procedure_returns_the_line_note() {
    let sql = bill_batch();
    assert!(sql.contains("FT.TaxAmount, FT.STaxAmount, FT.Comment,\n"));
    let select = &sql[sql.rfind("    SELECT\n").expect("final select")..];
    assert!(select.contains(
        "TC.TransactionGroup AS TransactionGroup, -- RT-1496: 2 payment, 3 transfer: printed as paid, not as a discount\n"
    ));
    assert!(select.contains(
        "        NULLIF(LTRIM(RTRIM(dbo.fTCVNToUnicode(ISNULL(FT.Comment, N'')))), N'') AS Note,\n"
    ));
    assert!(select.contains("AS CodeDescription\n    FROM #bl FT\n"));
}

/// RT-2111: srCI_FolioInformation returns the booking's company (Folio.CompanyName) and the first non-cancelled
/// guest's address (AdditionalName.Address1), both TCVN-3 decoded and empty as NULL, as the .NET procedure does.
#[test]
fn folio_information_returns_company_and_guest_address() {
    let sql = proc_batch("srCI_FolioInformation");
    assert!(sql.contains("CAST(ISNULL(F.ConfirmPrintFlag, 0) AS BIT) AS ConfirmPrintFlag,\n"));
    assert!(sql.contains(
        "        NULLIF(LTRIM(RTRIM(dbo.fTCVNToUnicode(ISNULL(F.CompanyName, N'')))), N'') AS CompanyName,\n        GA.GuestAddress\n    FROM dbo.Folio F WITH (NOLOCK)\n"
    ));
    assert!(sql.contains(
        "    OUTER APPLY (\n        SELECT TOP 1 NULLIF(LTRIM(RTRIM(dbo.fTCVNToUnicode(ISNULL(A.Address1, N'')))), N'') AS GuestAddress\n        FROM dbo.AdditionalName A WITH (NOLOCK)\n        WHERE A.FolioNum = F.FolioNum AND ISNULL(A.ACancelNum, 0) = 0\n        ORDER BY A.IdAddition\n    ) GA\n    WHERE F.FolioNum = @FolioNum;"
    ));
}

/// RT-3494 / RT-2955: the bill procedure returns the transaction code's sub-0 text as `CodeDescription`
/// (checkin commit ef788400), so a Check-In bill shows the revenue name, not the merged sub code names.
#[test]
fn bill_procedure_returns_the_code_description_of_sub_code_zero() {
    let bill = bill_batch();
    assert!(
        bill.contains("Sub0Description"),
        "the sub-0 OUTER APPLY is missing"
    );
    assert!(bill.contains("OUTER APPLY (SELECT TOP 1 T0.Description FROM dbo.TransactionCode"));
    assert!(
        bill.contains("AS CodeDescription"),
        "the CodeDescription column is missing"
    );
}
