//! RT-2329: the SQL bootstrap on a SMILE build that lacks a column a grant script names
//! (An Lâm Ninh Vân Bay: `pda-enroll` failed with error 4615 on every administrator).

mod bootstrap_support;
mod support;

use bootstrap_support::{FakeSqlAdmin, new_bootstrapper};
use dl_agent_pda_sync::capture::failure::code_for;
use dl_agent_pda_sync::config::codes;
use dl_agent_pda_sync::util::ctx::Ctx;
use support::TestEnv;

#[test]
fn a_missing_column_is_left_out_of_its_grant_and_the_setup_completes() {
    let env = TestEnv::new();
    let sql = FakeSqlAdmin::new();
    // tmpTrn without DscRef (an older SMILE build); every other table as unknown.
    sql.st().dbo_columns = Some(vec![
        "tmpTrn\tRsv2".to_owned(),
        "tmpTrn\tCheckNo".to_owned(),
    ]);
    let report = new_bootstrapper(&sql, &env.secrets)
        .run(false, None, None, &Ctx::background())
        .unwrap();
    assert!(report.steps.iter().all(|s| s.executed));
    let order = sql
        .executed()
        .into_iter()
        .find(|s| s.starts_with("order_grants:"))
        .unwrap();
    assert!(order.contains("GRANT UPDATE ON OBJECT::dbo.tmpTrn (Rsv2) TO [pda_sync];"));
    assert!(!order.contains("DscRef"));
    // Grants on tables the database does not list are run as written.
    assert!(order.contains("GRANT UPDATE ON OBJECT::dbo.tmpTrnInfo (PToOrder, POrderTime, OrderQty, Void) TO [pda_sync];"));
}

#[test]
fn without_a_column_list_the_scripts_run_as_written() {
    let env = TestEnv::new();
    let sql = FakeSqlAdmin::new();
    new_bootstrapper(&sql, &env.secrets)
        .run(false, None, None, &Ctx::background())
        .unwrap();
    let order = sql
        .executed()
        .into_iter()
        .find(|s| s.starts_with("order_grants:"))
        .unwrap();
    assert!(order.contains("GRANT UPDATE ON OBJECT::dbo.tmpTrn (Rsv2, DscRef) TO [pda_sync];"));
}

#[test]
fn error_4615_is_a_schema_mismatch_not_a_missing_right() {
    assert_eq!(code_for(4615, 16), codes::SQL_SCHEMA_MISMATCH);
    // Permission refusals stay access refusals (the next administrator is tried).
    for n in [229, 230, 262, 297, 300] {
        assert_eq!(code_for(n, 14), codes::SQL_NO_ACCESS, "{n}");
    }
}
