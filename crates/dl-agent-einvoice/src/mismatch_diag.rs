//! RT-2723: when the amount check rejects a Front Office bill, the error also carries the
//! numeric source columns of that folio line and of its sibling split rows, so a split can
//! be told from a discount from the logs alone. Diagnostics only: the check itself and the
//! outcome of the collect never change.

use std::time::{Duration, Instant};

use crate::domain::{CollectedInvoice, PushItem};
use crate::log::{self, V};
use crate::sql::Sql;

/// Upper bound of each extra read; it is also capped by what is left of the cycle.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Sibling split rows (and item rows) carried by one error.
const MAX_ROWS: usize = 10;
/// Longest value kept, so that the whole message stays under the Hub's 4000 characters.
const MAX_VALUE: usize = 16;

/// The start of every read: the select list of a folio row. Columns that differ between PMS
/// releases are probed, a missing one reads as NULL.
macro_rules! folio_columns {
    () => {
        r"
SET NOCOUNT ON;
DECLARE @t nvarchar(100) = N'dbo.FolioTransaction';
DECLARE @folio nvarchar(100) = CASE WHEN COL_LENGTH(@t, 'FolioNumber') IS NULL THEN N'NULL' ELSE N't.FolioNumber' END;
DECLARE @origin nvarchar(100) = CASE WHEN COL_LENGTH(@t, 'OriginFolioNumber') IS NULL THEN N'NULL' ELSE N't.OriginFolioNumber' END;
DECLARE @balance nvarchar(100) = CASE WHEN COL_LENGTH(@t, 'FolioBalanceCode') IS NULL THEN N'NULL' ELSE N't.FolioBalanceCode' END;
DECLARE @total nvarchar(100) = CASE WHEN COL_LENGTH(@t, 'TransactionAmount') IS NULL THEN N'NULL' ELSE N't.TransactionAmount' END;
DECLARE @discount nvarchar(100) = CASE WHEN COL_LENGTH(@t, 'Discount') IS NULL THEN N'NULL' ELSE N't.Discount' END;
DECLARE @cols nvarchar(max) = N'CAST(t.TransactionID AS varchar(40)), CAST(' + @folio
    + N' AS varchar(40)), CAST(' + @origin + N' AS varchar(40)), CAST(' + @balance
    + N' AS varchar(40)), CAST(CAST(t.SubAmount AS decimal(19,4)) AS varchar(40)), CAST(CAST(' + @total
    + N' AS decimal(19,4)) AS varchar(40)), CAST(CAST(' + @discount
    + N' AS decimal(19,4)) AS varchar(40)), CAST(NULL AS varchar(40)), CAST(NULL AS varchar(40)), CAST(NULL AS varchar(40))';
DECLARE @item nvarchar(max) = N'SELECT ''I'', CAST(i.TrnID AS varchar(40)), NULL, NULL, NULL, NULL, NULL, NULL,'
    + N' CAST(CAST(i.Qty AS decimal(19,4)) AS varchar(40)),'
    + N' CAST(CAST(i.Price AS decimal(19,4)) AS varchar(40)),'
    + N' CAST(CAST(i.Amount AS decimal(19,4)) AS varchar(40))'
    + N' FROM (SELECT TOP (10) p.TrnID, p.Qty, p.Price, p.Amount FROM dbo.ItemPosted p';
"
    };
}

/// First read: the folio line alone, a primary key lookup. SELECT only; numbers and the
/// balance code, no names, texts or room numbers. Row layout: kind (L line, S sibling,
/// I item), TransactionID, FolioNumber, OriginFolioNumber, FolioBalanceCode, SubAmount,
/// TransactionAmount, Discount, Quantity, ItemPrice, Amount.
pub const LINE_SQL: &str = concat!(
    folio_columns!(),
    r"
DECLARE @sql nvarchar(max) = N'SELECT CAST(''L'' AS varchar(1)), ' + @cols
    + N' FROM dbo.FolioTransaction t WHERE t.TransactionID = @id';
DECLARE @id bigint = CAST(@Key AS bigint);
EXEC sp_executesql @sql, N'@id bigint', @id = @id;
"
);

/// Second read, same row layout: the line's own items. Apart from the line, because
/// `ItemPosted.TrnID` has no index in the vendor schema.
pub const ITEMS_SQL: &str = concat!(
    folio_columns!(),
    r"
DECLARE @sql nvarchar(max) = @item + N' WHERE p.TrnID = @id) i';
DECLARE @id bigint = CAST(@Key AS bigint);
EXEC sp_executesql @sql, N'@id bigint', @id = @id;
"
);

/// Third read, same row layout: the sibling split rows and their items. The siblings are
/// searched once and kept in a table variable. `RefNumber` only joins the halves of one
/// split; it is never selected.
pub const SIBLING_SQL: &str = concat!(
    folio_columns!(),
    r"
DECLARE @ref nvarchar(200) = CASE WHEN COL_LENGTH(@t, 'RefNumber') IS NULL THEN N''
    ELSE N' OR (t.RefNumber = a.RefNumber AND a.RefNumber <> '''')' END;
DECLARE @sql nvarchar(max) = N'DECLARE @ids TABLE (TransactionID numeric(18,0) PRIMARY KEY);'
    + N' INSERT @ids SELECT TOP (10) t.TransactionID'
    + N' FROM dbo.FolioTransaction a JOIN dbo.FolioTransaction t'
    + N' ON t.TransactionCode = a.TransactionCode AND t.TransactionDate = a.TransactionDate'
    + N' AND t.TransactionID <> a.TransactionID AND (t.SubAmount = a.SubAmount' + @ref + N')'
    + N' WHERE a.TransactionID = @id ORDER BY t.TransactionID;'
    + N' SELECT CAST(''S'' AS varchar(1)), ' + @cols
    + N' FROM @ids s JOIN dbo.FolioTransaction t ON t.TransactionID = s.TransactionID'
    + N' UNION ALL ' + @item
    + N' WHERE p.TrnID IN (SELECT TransactionID FROM @ids) ORDER BY p.TrnID) i';
DECLARE @id bigint = CAST(@Key AS bigint);
EXEC sp_executesql @sql, N'@id bigint', @id = @id;
"
);

type Rows = Vec<Vec<String>>;

/// [`crate::push_item`], with the source numbers appended to an amount mismatch of a Front
/// Office bill. The reads run only then, each within what is left until `deadline`.
///
/// # Errors
/// Exactly when [`crate::push_item`] fails.
pub fn push_item(sql: &Sql, inv: CollectedInvoice, deadline: Instant) -> Result<PushItem, String> {
    let key = match inv.mismatch_line_key() {
        Some(k) if inv.source == "FO" => k.to_owned(),
        _ => return crate::push_item(inv),
    };
    crate::push_item(inv).map_err(|error| {
        with_source(error, |query| {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("no time left in the cycle".to_owned());
            }
            sql.query_text("FO", query, &[("Key", &key)], left.min(TIMEOUT))
        })
    })
}

/// Appends the rows of [`LINE_SQL`], [`ITEMS_SQL`] and [`SIBLING_SQL`] to `error`. Without
/// the line the error stays as it was; each later read that fails reads "unread".
fn with_source(error: String, mut read: impl FnMut(&str) -> Result<Rows, String>) -> String {
    let mut rows = match read(LINE_SQL) {
        Ok(rows) => rows,
        Err(e) => {
            log::warn("read: mismatch source rows failed", &[("error", V::S(&e))]);
            return error;
        }
    };
    if !rows.iter().any(|r| r.first().is_some_and(|k| k == "L")) {
        log::warn("read: mismatch source line not found", &[]);
        return error;
    }
    let mut extend = |query: &str, failed: &str| match read(query) {
        Ok(more) => {
            rows.extend(more);
            true
        }
        Err(e) => {
            log::warn(failed, &[("error", V::S(&e))]);
            false
        }
    };
    let items_read = extend(ITEMS_SQL, "read: mismatch item rows failed");
    let siblings_read = extend(SIBLING_SQL, "read: mismatch sibling rows failed");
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
    let none = |s: String| if s.is_empty() { "none".to_owned() } else { s };
    let split = if siblings_read {
        none(split)
    } else {
        "unread".to_owned()
    };
    // Sibling items may still follow when only the line's own items are missing.
    let items = if items_read {
        none(items)
    } else {
        format!("unread{items}")
    };
    format!(
        "{error}; src(TransactionID,FolioNumber,OriginFolioNumber,FolioBalanceCode,\
         SubAmount,TransactionAmount,Discount) line={line} split={split}; \
         items(TransactionID,Quantity,ItemPrice,Amount)={items}"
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

    /// Answers the three reads in their order.
    fn reads(
        line: Result<Rows, &str>,
        items: Result<Rows, &str>,
        siblings: Result<Rows, &str>,
    ) -> String {
        with_source(ERROR.to_owned(), |query| {
            let answer = match query {
                LINE_SQL => &line,
                ITEMS_SQL => &items,
                _ => &siblings,
            };
            answer.clone().map_err(str::to_owned)
        })
    }

    const TIMED_OUT: &str = "agent: diagnostic query (FO): request timed out and was cancelled";

    fn line_row() -> Vec<String> {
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
        ])
    }

    fn sibling_row() -> Vec<String> {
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
        ])
    }

    fn item_row(id: &str) -> Vec<String> {
        row([
            "I",
            id,
            "",
            "",
            "",
            "",
            "",
            "",
            "2.0000",
            "25980.0000",
            "51960.0000",
        ])
    }

    fn expected(split: &str, items: &str) -> String {
        format!(
            "{ERROR}; src(TransactionID,FolioNumber,OriginFolioNumber,FolioBalanceCode,\
             SubAmount,TransactionAmount,Discount) line=[501,12,-,A,30000,34500,0] \
             split={split}; items(TransactionID,Quantity,ItemPrice,Amount)={items}"
        )
    }

    #[test]
    fn carries_the_line_its_split_rows_and_the_items() {
        assert_eq!(
            reads(
                Ok(vec![line_row()]),
                Ok(vec![item_row("501")]),
                Ok(vec![sibling_row()])
            ),
            expected("[502,13,12,B,30000,34500,0.5]", "[501,2,25980,51960]")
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
        let out = reads(
            Ok(rows[..30].to_vec()),
            Ok(rows[60..].to_vec()),
            Ok(rows[30..].to_vec()),
        );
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
    fn a_failed_or_empty_line_read_leaves_the_error_and_skips_the_siblings() {
        for line in [Err("timeout".to_owned()), Ok(Vec::new())] {
            let mut calls = 0;
            let out = with_source(ERROR.to_owned(), |_| {
                calls += 1;
                line.clone()
            });
            assert_eq!(out, ERROR);
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn a_failed_sibling_read_still_reports_the_line_and_its_items() {
        assert_eq!(
            reads(
                Ok(vec![line_row()]),
                Ok(vec![item_row("501")]),
                Err(TIMED_OUT)
            ),
            expected("unread", "[501,2,25980,51960]")
        );
    }

    #[test]
    fn a_failed_item_read_still_reports_the_line_and_the_siblings() {
        let siblings = vec![sibling_row(), item_row("502")];
        assert_eq!(
            reads(Ok(vec![line_row()]), Err(TIMED_OUT), Ok(siblings)),
            expected("[502,13,12,B,30000,34500,0.5]", "unread[502,2,25980,51960]")
        );
        assert_eq!(
            reads(Ok(vec![line_row()]), Err(TIMED_OUT), Err(TIMED_OUT)),
            expected("unread", "unread")
        );
    }
}
