//! The money card grant script on this agent (RT-1558 S033b, ADR 0208): 220 runs after 200 and
//! before the temporary full read/write script, grants SELECT/INSERT on the two money card tables
//! and UPDATE only on the `MoneyCardAccount` columns the issue batch sets, and its existence
//! check covers exactly those grants.

use dl_agent_pda_sync::bootstrap::money_card_check::{
    MONEY_CARD_TABLE_GRANTS, MONEY_CARD_UPDATE_COLUMNS, money_card_grants_query,
};
use dl_agent_pda_sync::bootstrap::{STEPS, StepKind, read_script};
use dl_agent_pda_sync::commands::params::{
    MONEY_CARD_BALANCE_SQL, MONEY_CARD_GATES_SQL, MONEY_CARD_ISSUE_SQL, MONEY_CARD_TOPUP_SQL,
};
use std::collections::BTreeSet;

/// The code of a script without its `--` comments.
fn code(sql: &str) -> String {
    sql.split('\n')
        .map(|l| l.find("--").map_or(l, |at| &l[..at]))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether `sql` holds one of `any` as a whole word (case-insensitive).
fn has_word(sql: &str, any: &[&str]) -> bool {
    sql.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| any.contains(&w.to_uppercase().as_str()))
}

/// The `(N'obj', N'perm', N'col' | NULL)` rows of the script's grant table.
fn rows(sql: &str) -> BTreeSet<(String, String, Option<String>)> {
    sql.lines()
        .map(str::trim)
        .filter(|l| l.starts_with("(N'"))
        .map(|l| {
            let parts: Vec<&str> = l.split("N'").collect();
            let field = |i: usize| {
                parts
                    .get(i)
                    .map(|p| p.split('\'').next().unwrap().to_owned())
            };
            (field(1).unwrap(), field(2).unwrap(), field(3))
        })
        .collect()
}

/// The table names after each `prefix` (e.g. `INSERT INTO dbo.`).
fn tables_after(sql: &str, prefix: &str) -> BTreeSet<String> {
    sql.match_indices(prefix)
        .map(|(at, _)| {
            sql[at + prefix.len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect()
        })
        .collect()
}

/// The columns the `SET` clauses of the `UPDATE dbo.MoneyCardAccount` statements assign.
fn updated_columns(sql: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (at, _) in sql.match_indices("UPDATE dbo.MoneyCardAccount") {
        let rest = &sql[at..];
        let set = &rest[rest.find(" SET ").unwrap() + 5..rest.find(" WHERE ").unwrap()];
        for assignment in set.split(',') {
            // A comma inside a value (`ISNULL(a, b)`) leaves a piece without an assignment.
            let Some((column, _)) = assignment.split_once('=') else {
                continue;
            };
            let column = column.trim();
            if !column.is_empty() && column.chars().all(|c| c.is_alphanumeric()) {
                out.insert(column.to_owned());
            }
        }
    }
    out
}

#[test]
fn money_card_script_runs_after_the_po_number_grants_and_before_full_read_write() {
    let at = STEPS
        .iter()
        .position(|s| s.id == "money_card_grants")
        .expect("the step exists");
    let step = STEPS[at];
    assert_eq!(
        (step.id, step.kind, step.object_name, step.resource_name),
        (
            "money_card_grants",
            StepKind::MoneyCardGrants,
            "pda_sync",
            "Sql.220_money_card_grants.sql"
        )
    );
    assert!(!step.server_level);
    assert_eq!(STEPS[at - 1].id, "po_number_grants");
    // The picture, Front Office post and A/R post grants (230..255) follow it.
    assert_eq!(STEPS[at + 1].id, "fo_picture_grants");
    assert_eq!(STEPS[STEPS.len() - 1].id, "full_rw_grants");
}

#[test]
fn money_card_script_grants_only_what_the_batches_touch() {
    let sql = code(read_script("Sql.220_money_card_grants.sql").unwrap());
    let scripted = rows(&sql);
    let expected: BTreeSet<(String, String, Option<String>)> = MONEY_CARD_TABLE_GRANTS
        .iter()
        .map(|(t, p)| ((*t).to_owned(), (*p).to_owned(), None))
        .chain(MONEY_CARD_UPDATE_COLUMNS.iter().map(|c| {
            (
                "MoneyCardAccount".to_owned(),
                "UPDATE".to_owned(),
                Some((*c).to_owned()),
            )
        }))
        .collect();
    assert_eq!(scripted, expected);

    // Every column the issue sets is granted, and nothing more.
    let issue = MONEY_CARD_ISSUE_SQL
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let granted: BTreeSet<String> = MONEY_CARD_UPDATE_COLUMNS
        .iter()
        .map(|c| (*c).to_owned())
        .collect();
    assert_eq!(updated_columns(&issue), granted);

    // The batches write only the two tables, and update only the account.
    let all = [
        MONEY_CARD_GATES_SQL,
        MONEY_CARD_ISSUE_SQL,
        MONEY_CARD_TOPUP_SQL,
        MONEY_CARD_BALANCE_SQL,
    ]
    .concat();
    assert_eq!(
        tables_after(&all, "INSERT INTO dbo."),
        BTreeSet::from(["MoneyCardAccount".to_owned(), "MoneyCardTrn".to_owned()])
    );
    assert_eq!(
        tables_after(&all, "UPDATE dbo."),
        BTreeSet::from(["MoneyCardAccount".to_owned()])
    );
    assert!(!has_word(
        &all,
        &["DELETE", "MERGE", "IDENTITY_INSERT", "ALTER"]
    ));

    for needle in [
        "IF OBJECT_ID(N'dbo.' + QUOTENAME(@obj), N'U') IS NOT NULL",
        "AND (@col IS NULL OR COL_LENGTH(N'dbo.' + QUOTENAME(@obj), @col) IS NOT NULL)",
        "SET @sql = N'GRANT ' + @perm + N' ON OBJECT::dbo.' + QUOTENAME(@obj)",
        "N' (' + QUOTENAME(@col) + N')'",
        "N' TO [pda_sync];'",
        "EXECUTE sys.sp_executesql @sql;",
    ] {
        assert!(sql.contains(needle), "{needle}");
    }
    assert_eq!(sql.matches("GRANT ").count(), 1);
    assert!(!has_word(
        &sql,
        &[
            "CREATE",
            "ALTER",
            "DROP",
            "TRUNCATE",
            "DENY",
            "REVOKE",
            "MERGE",
            "DELETE",
            "IDENTITY_INSERT"
        ]
    ));
}

#[test]
fn money_card_check_covers_every_grant_and_skips_what_the_store_lacks() {
    let q = money_card_grants_query();
    for (table, permission) in MONEY_CARD_TABLE_GRANTS {
        assert!(
            q.contains(&format!(
                "(OBJECT_ID(N'dbo.{table}', N'U') IS NULL OR EXISTS (SELECT 1 FROM sys.database_permissions p"
            )),
            "{table}"
        );
        assert!(
            q.contains(&format!("p.permission_name = '{permission}'")),
            "{permission}"
        );
    }
    for column in MONEY_CARD_UPDATE_COLUMNS {
        assert!(q.contains(&format!("N'{column}'")), "{column}");
    }
    assert!(q.contains("c.object_id = OBJECT_ID(N'dbo.MoneyCardAccount', N'U')"));
    assert!(q.contains("p.minor_id IN (0, c.column_id)"));
    assert!(q.contains("u.name = @name"));
    assert!(q.starts_with("SELECT CASE WHEN ") && q.ends_with(" THEN 1 ELSE 0 END"));
}
