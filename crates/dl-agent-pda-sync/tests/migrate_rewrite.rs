//! RT-1932: the `legacy.export` a `migrate.run` for `pda-sync` becomes is a valid payload.

use dl_agent::command::Command;
use dl_agent::migrate_cmd::rewrite;
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::legacy_export::LegacyExportPayload;
use dl_json::json;

#[test]
fn the_rewritten_command_parses_and_a_dry_run_does_not_commit() {
    for (dry, commit) in [(true, false), (false, true)] {
        let cmd = Command {
            id: "c9".into(),
            kind: "migrate.run".into(),
            module: None,
            args: json!({"module": "pda-sync", "site_ref": "D:\\apps\\pda", "dry_run": dry}),
            expires_at: u64::MAX,
        };
        let out = rewrite(&cmd).unwrap();
        let p = LegacyExportPayload::from_json(&out.args.to_string()).expect("payload parses");
        assert_eq!(p.problem(), None);
        assert_eq!(p.commit, commit);
        assert_eq!(p.site_root.as_deref(), Some("D:\\apps\\pda"));
        assert!(!p.take_offline && !p.allow_live);
    }
}
