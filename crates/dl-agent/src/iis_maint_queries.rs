//! The two read-only queries that guard `iis.maintenance on` (RT-2172): no open check and no open
//! KDS ticket may be left in SMILE_POS when the site goes into maintenance.
//!
//! Both are plain `SELECT COUNT(*)` statements on the open-check tables POS WIN and the PDA order
//! verbs share (`dbo.tmpInvoice`, `dbo.tmpTrnInfo`); the tests pin that they stay read-only,
//! single-statement and limited to those tables.

/// The database the guard reads.
pub const GUARD_DATABASE: &str = "SMILE_POS";

/// Open checks: `tmpInvoice.Status = 1` is an open check (the order verbs refuse every other status
/// with `bill_not_open`).
pub const OPEN_CHECKS: &str = "SELECT COUNT(*) AS n FROM dbo.tmpInvoice WHERE Status = 1";

/// KDS tickets still on the kitchen screen: a line of an open check that was sent to the kitchen
/// (`POrderTime` set), is not voided and is not yet marked done (`IsDone`).
pub const KDS_TICKETS: &str = "SELECT COUNT(*) AS n FROM dbo.tmpTrnInfo i \
INNER JOIN dbo.tmpInvoice v ON v.CheckNo = i.CheckNo \
WHERE v.Status = 1 AND i.POrderTime IS NOT NULL AND ISNULL(i.Void, 0) = 0 AND ISNULL(i.IsDone, 0) = 0";

/// Every guard query, by the name the answer uses.
pub const GUARDS: &[(&str, &str)] = &[("open_checks", OPEN_CHECKS), ("kds_tickets", KDS_TICKETS)];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_are_single_read_only_selects() {
        for (name, sql) in GUARDS {
            let up = sql.to_uppercase();
            assert!(up.starts_with("SELECT COUNT(*) AS N FROM "), "{name}");
            assert!(!sql.contains(';'), "{name}: one statement");
            for bad in [
                "INSERT", "UPDATE", "DELETE", "EXEC", "DROP", "ALTER", "CREATE", "MERGE", "INTO ",
                "TRUNCATE", "--",
            ] {
                assert!(!up.contains(bad), "{name} must not contain {bad}");
            }
        }
    }

    #[test]
    fn guards_read_only_the_open_check_tables() {
        for (name, sql) in GUARDS {
            for word in sql.split_whitespace() {
                if let Some(t) = word.strip_prefix("dbo.") {
                    assert!(
                        ["tmpInvoice", "tmpTrnInfo"].contains(&t),
                        "{name} reads {t}"
                    );
                }
            }
        }
        assert!(OPEN_CHECKS.contains("dbo.tmpInvoice"));
        assert!(KDS_TICKETS.contains("dbo.tmpTrnInfo"));
    }

    #[test]
    fn guard_names_are_the_answer_keys() {
        let names: Vec<&str> = GUARDS.iter().map(|g| g.0).collect();
        assert_eq!(names, ["open_checks", "kds_tickets"]);
        assert_eq!(GUARD_DATABASE, "SMILE_POS");
    }
}
