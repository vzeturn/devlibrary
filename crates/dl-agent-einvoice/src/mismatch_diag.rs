//! RT-2723: when the amount check rejects a Front Office bill, the error also carries the
//! numeric source columns of that folio line and of its sibling split rows, so a split can
//! be told from a discount from the logs alone. Diagnostics only: the check itself and the
//! outcome of the collect never change.

use std::time::Duration;

use crate::domain::{CollectedInvoice, PushItem};
use crate::log::{self, V};
use crate::sql::Sql;

/// Upper bound of the extra read; it is also capped by what is left of the cycle.
const TIMEOUT: Duration = Duration::from_secs(5);
/// Sibling split rows (and item rows) carried by one error.
const MAX_ROWS: usize = 10;
/// Longest value kept, so that the whole message stays under the Hub's 4000 characters.
const MAX_VALUE: usize = 16;

/// SELECT only; numbers and the balance code, no names, texts or room numbers. Columns that
/// differ between PMS releases are probed, a missing one reads as NULL. Row layout:
/// kind (L line, S sibling, I item), TransactionID, FolioNumber, OriginFolioNumber,
/// FolioBalanceCode, SubAmount, TransactionAmount, Discount, Quantity, ItemPrice, Amount.
/// `RefNumber` only joins the halves of one split; it is never selected.
pub const SOURCE_SQL: &str = r"
SET NOCOUNT ON;
DECLARE @t nvarchar(100) = N'dbo.FolioTransaction';
DECLARE @folio nvarchar(100) = CASE WHEN COL_LENGTH(@t, 'FolioNumber') IS NULL THEN N'NULL' ELSE N't.FolioNumber' END;
DECLARE @origin nvarchar(100) = CASE WHEN COL_LENGTH(@t, 'OriginFolioNumber') IS NULL THEN N'NULL' ELSE N't.OriginFolioNumber' END;
DECLARE @balance nvarchar(100) = CASE WHEN COL_LENGTH(@t, 'FolioBalanceCode') IS NULL THEN N'NULL' ELSE N't.FolioBalanceCode' END;
DECLARE @total nvarchar(100) = CASE WHEN COL_LENGTH(@t, 'TransactionAmount') IS NULL THEN N'NULL' ELSE N't.TransactionAmount' END;
DECLARE @discount nvarchar(100) = CASE WHEN COL_LENGTH(@t, 'Discount') IS NULL THEN N'NULL' ELSE N't.Discount' END;
DECLARE @ref nvarchar(200) = CASE WHEN COL_LENGTH(@t, 'RefNumber') IS NULL THEN N''
    ELSE N' OR (t.RefNumber = a.RefNumber AND a.RefNumber <> '''')' END;
DECLARE @cols nvarchar(max) = N'CAST(t.TransactionID AS varchar(40)), CAST(' + @folio
    + N' AS varchar(40)), CAST(' + @origin + N' AS varchar(40)), CAST(' + @balance
    + N' AS varchar(40)), CAST(CAST(t.SubAmount AS decimal(19,4)) AS varchar(40)), CAST(CAST(' + @total
    + N' AS decimal(19,4)) AS varchar(40)), CAST(CAST(' + @discount
    + N' AS decimal(19,4)) AS varchar(40)), CAST(NULL AS varchar(40)), CAST(NULL AS varchar(40)), CAST(NULL AS varchar(40))';
DECLARE @siblings nvarchar(max) = N' FROM dbo.FolioTransaction a JOIN dbo.FolioTransaction t'
    + N' ON t.TransactionCode = a.TransactionCode AND t.TransactionDate = a.TransactionDate'
    + N' AND t.TransactionID <> a.TransactionID AND (t.SubAmount = a.SubAmount' + @ref + N')'
    + N' WHERE a.TransactionID = @id';
DECLARE @sql nvarchar(max) = N'SELECT CAST(''L'' AS varchar(1)), ' + @cols
    + N' FROM dbo.FolioTransaction t WHERE t.TransactionID = @id'
    + N' UNION ALL SELECT ''S'', ' + @cols
    + N' FROM (SELECT TOP (10) t.*' + @siblings + N' ORDER BY t.TransactionID) t'
    + N' UNION ALL SELECT ''I'', CAST(i.TrnID AS varchar(40)), NULL, NULL, NULL, NULL, NULL, NULL,'
    + N' CAST(CAST(i.Qty AS decimal(19,4)) AS varchar(40)),'
    + N' CAST(CAST(i.Price AS decimal(19,4)) AS varchar(40)),'
    + N' CAST(CAST(i.Amount AS decimal(19,4)) AS varchar(40))'
    + N' FROM (SELECT TOP (10) p.TrnID, p.Qty, p.Price, p.Amount FROM dbo.ItemPosted p'
    + N' WHERE p.TrnID = @id OR p.TrnID IN (SELECT TOP (10) t.TransactionID' + @siblings
    + N' ORDER BY t.TransactionID)'
    + N' ORDER BY CASE WHEN p.TrnID = @id THEN 0 ELSE 1 END, p.TrnID) i';
DECLARE @id bigint = CAST(@Key AS bigint);
EXEC sp_executesql @sql, N'@id bigint', @id = @id;
";

/// [`crate::push_item`], with the source numbers appended to an amount mismatch of a Front
/// Office bill. The read runs only then; when it fails the error stays as it was.
///
/// # Errors
/// Exactly when [`crate::push_item`] fails.
pub fn push_item(sql: &Sql, inv: CollectedInvoice, timeout: Duration) -> Result<PushItem, String> {
    let key = match inv.mismatch_line_key() {
        Some(k) if inv.source == "FO" => k.to_owned(),
        _ => return crate::push_item(inv),
    };
    crate::push_item(inv).map_err(|error| {
        let rows = sql.query_text("FO", SOURCE_SQL, &[("Key", &key)], timeout.min(TIMEOUT));
        with_source(error, rows)
    })
}

/// Appends the rows of [`SOURCE_SQL`] to `error`.
fn with_source(error: String, rows: Result<Vec<Vec<String>>, String>) -> String {
    let rows = match rows {
        Ok(rows) => rows,
        Err(e) => {
            log::warn("read: mismatch source rows failed", &[("error", V::S(&e))]);
            return error;
        }
    };
    // FolioTransaction rows use cells 1..8, item rows the id and cells 8..11.
    let of = |kind: &str, cells: &[usize]| -> String {
        rows.iter()
            .filter(|r| r.first().is_some_and(|k| k == kind))
            .take(MAX_ROWS)
            .map(|r| {
                let v: Vec<String> = cells.iter().map(|&i| value(r.get(i))).collect();
                format!("[{}]", v.join(","))
            })
            .collect()
    };
    const FOLIO: [usize; 7] = [1, 2, 3, 4, 5, 6, 7];
    let (line, split, items) = (of("L", &FOLIO), of("S", &FOLIO), of("I", &[1, 8, 9, 10]));
    if line.is_empty() {
        log::warn("read: mismatch source line not found", &[]);
        return error;
    }
    let none = |s: String| if s.is_empty() { "none".to_owned() } else { s };
    format!(
        "{error}; src(TransactionID,FolioNumber,OriginFolioNumber,FolioBalanceCode,\
         SubAmount,TransactionAmount,Discount) line={line} split={}; \
         items(TransactionID,Quantity,ItemPrice,Amount)={}",
        none(split),
        none(items)
    )
}

/// One cell: "-" for NULL, decimals without trailing zeros, bounded and free of separators.
fn value(cell: Option<&String>) -> String {
    let mut s = cell.map_or("", |c| c.trim());
    if s.contains('.') {
        s = s.trim_end_matches('0').trim_end_matches('.');
    }
    if s.is_empty() {
        return "-".to_owned();
    }
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        .take(MAX_VALUE)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: [&str; 11]) -> Vec<String> {
        cells.iter().map(|c| (*c).to_owned()).collect()
    }

    const ERROR: &str = "agent: FO:7 line 0 amount mismatch: merged=30000, sum(detail)=51960";

    #[test]
    fn carries_the_line_its_split_rows_and_the_items() {
        let rows = vec![
            row([
                "L",
                "501",
                "12",
                "",
                "A",
                "30000.0000",
                "34500.0000",
                "0.0000",
                "",
                "",
                "",
            ]),
            row([
                "S",
                "502",
                "13",
                "12",
                "B",
                "30000.0000",
                "34500.0000",
                "0.5000",
                "",
                "",
                "",
            ]),
            row([
                "I",
                "501",
                "",
                "",
                "",
                "",
                "",
                "",
                "2.0000",
                "25980.0000",
                "51960.0000",
            ]),
        ];
        assert_eq!(
            with_source(ERROR.to_owned(), Ok(rows)),
            format!(
                "{ERROR}; src(TransactionID,FolioNumber,OriginFolioNumber,FolioBalanceCode,\
                 SubAmount,TransactionAmount,Discount) line=[501,12,-,A,30000,34500,0] \
                 split=[502,13,12,B,30000,34500,0.5]; \
                 items(TransactionID,Quantity,ItemPrice,Amount)=[501,2,25980,51960]"
            )
        );
    }

    #[test]
    fn stays_bounded() {
        let wide = "123456789012345678901234567890";
        let mut rows = Vec::new();
        for kind in ["L", "S", "I"] {
            for _ in 0..30 {
                let mut r = row([wide; 11]);
                r[0] = kind.to_owned();
                rows.push(r);
            }
        }
        let out = with_source(ERROR.to_owned(), Ok(rows));
        assert_eq!(out.matches("split=[").count(), 1);
        let split = out
            .split("split=")
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        assert_eq!(split.matches('[').count(), MAX_ROWS);
        assert!(out.len() < 3900, "{}", out.len());
    }

    #[test]
    fn a_failed_or_empty_read_leaves_the_error_as_it_was() {
        assert_eq!(with_source(ERROR.to_owned(), Err("timeout".into())), ERROR);
        assert_eq!(with_source(ERROR.to_owned(), Ok(Vec::new())), ERROR);
    }
}
