//! The module against a fake SMILE PMS cloud on a local socket: enroll, token, hello (with
//! the ops this build runs), an op round trip, journal replays, a reconnect after a close,
//! retired and bad frames, terminal stops and `pms.reconnect`.

mod support;

use std::time::Duration;

use dl_agent::supervisor::ModuleState;
use dl_agent_pms::keystore::IDENTITY_FILE;
use dl_agent_pms::wire;
use dl_json::Value;
use support::{
    End, FakeCloud, FakeExec, Session, TestDir, custom_op, metric, module, op_id, rig, section,
};

const MIGRATE_FRAME: &str = include_str!("../testdata/agent-protocol/migrate.json");
const READ_FRAME: &str = include_str!("../testdata/agent-protocol/op-read.json");

#[test]
fn enrolls_runs_ops_and_reconnects_after_a_close() {
    let dir = TestDir::new("e2e");
    let cloud = FakeCloud::start(
        "CODE-1",
        vec![
            Session::new(&[op_id(1)], End::Close(1011)),
            Session::new(&[op_id(2)], End::Hold),
        ],
    );
    let cfg = support::write_config(&dir, &cloud.base, Some("CODE-1"));
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(5000, |s| s.state == ModuleState::Running);
    assert_eq!(st.state, ModuleState::Running, "{st:?}");

    let seen = cloud.wait(10_000, |s| s.results.len() == 2);
    assert_eq!(
        seen.results,
        [
            (op_id(1), "applied".to_owned()),
            (op_id(2), "applied".to_owned())
        ]
    );
    assert_eq!(seen.enrolls, 1);
    assert!(seen.tokens >= 1);
    assert_eq!(seen.streams, 2);
    assert_eq!(seen.hellos.len(), 2);
    for h in &seen.hellos {
        assert!(h.starts_with("dl-agent-") && h.len() <= 32, "{h}");
    }
    assert!(seen.bad.is_empty(), "{:?}", seen.bad);

    // Enrolled for good: identity written, the one-time code scrubbed from the file.
    assert!(dir.path("state").join(IDENTITY_FILE).is_file());
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(!text.contains("enrollment_code"), "{text}");

    let st = r.tick_until(5000, |s| {
        s.state == ModuleState::Running
            && metric(s, "ops_ok") == Some(2)
            && metric(s, "reconnects") == Some(1)
            // The worker counts the op (ops_ok) before it ends (ops_inflight): wait for both.
            && metric(s, "ops_inflight") == Some(0)
    });
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    assert_eq!(st.detail, format!("connected to {}", cloud.base));
    assert_eq!(metric(&st, "ops_ok"), Some(2), "{:?}", st.metrics);
    assert_eq!(metric(&st, "reconnects"), Some(1), "{:?}", st.metrics);
    assert_eq!(metric(&st, "ops_inflight"), Some(0));
    assert!(metric(&st, "last_op_unix").unwrap_or(0) > 0);

    let status = r.command("pms.status");
    assert!(status.ok);
    let v = dl_json::parse(&status.output).unwrap();
    assert_eq!(v.get("connected").and_then(Value::as_bool), Some(true));
    assert_eq!(v.get("ops_ok").and_then(Value::as_u64), Some(2));
    // A close the agent can recover from is not a problem report.
    assert!(r.codes().is_empty(), "{:?}", r.codes());

    // pms.reconnect closes the stream normally and connects again.
    assert!(r.command("pms.reconnect").ok);
    let seen = cloud.wait(5000, |s| s.hellos.len() == 3);
    assert_eq!(seen.hellos.len(), 3);
    assert_eq!(seen.closes, [1000]);
    assert!(r.stop() < Duration::from_secs(3));
    assert_eq!(
        cloud.wait(2000, |s| s.closes.len() == 2).closes,
        [1000, 1000]
    );
}

#[test]
fn a_refused_code_parks_the_module_with_an_auth_report() {
    let dir = TestDir::new("refused");
    let cloud = FakeCloud::start("CODE-1", Vec::new());
    let cfg = support::write_config(&dir, &cloud.base, Some("WRONG"));
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(5000, |s| s.state == ModuleState::Degraded);
    assert_eq!(st.state, ModuleState::Degraded, "{st:?}");
    assert!(st.detail.starts_with("enrollment refused"), "{}", st.detail);
    assert!(st.detail.contains("pms-enroll --force"), "{}", st.detail);
    assert!(!st.detail.contains("WRONG"), "{}", st.detail);
    assert_eq!(r.codes(), ["pms_auth_failed"]);
    assert_eq!(cloud.seen().refused_enrolls, 1);
    assert!(!dir.path("state").join(IDENTITY_FILE).exists());
    assert_eq!(r.tick_until(0, |_| true).restarts, 0);
    assert!(r.stop() < Duration::from_secs(2));
}

#[test]
fn a_superseded_close_parks_until_pms_reconnect() {
    let dir = TestDir::new("superseded");
    let cloud = FakeCloud::start("CODE-1", vec![Session::new(&[], End::Close(4409))]);
    let cfg = support::write_config(&dir, &cloud.base, Some("CODE-1"));
    let mut r = rig(module(FakeExec::new(Duration::ZERO)), section(&cfg));
    let st = r.tick_until(5000, |s| {
        s.state == ModuleState::Degraded && s.detail.contains("pms.reconnect")
    });
    assert_eq!(st.state, ModuleState::Degraded, "{st:?}");
    assert!(st.detail.contains("SmilePmsAgent"), "{}", st.detail);
    assert_eq!(r.codes(), ["pms_stream_failed"]);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        cloud.seen().streams,
        1,
        "a terminal stop must not reconnect by itself"
    );

    assert!(r.command("pms.reconnect").ok);
    let st = r.tick_until(5000, |s| s.state == ModuleState::Running);
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    assert_eq!(cloud.seen().streams, 2);
    assert!(r.stop() < Duration::from_secs(3));
}

/// The result frame for `id`.
fn result<'a>(frames: &'a [Value], id: &str) -> &'a Value {
    frames
        .iter()
        .find(|f| f.get("id").and_then(Value::as_str) == Some(id))
        .unwrap_or_else(|| panic!("no result for {id}: {frames:?}"))
}

fn err_code(v: &Value) -> Option<&str> {
    v.get("error")
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str)
}

#[test]
fn hello_names_the_ops_and_replays_are_answered_from_the_journal() {
    let dir = TestDir::new("replay");
    let keyed = custom_op(&op_id(1), &[("request_key", "rk-A".into())]);
    let replay_hit = custom_op(
        &op_id(2),
        &[("request_key", "rk-A".into()), ("replay", true.into())],
    );
    let replay_miss = custom_op(
        &op_id(3),
        &[("request_key", "rk-other".into()), ("replay", true.into())],
    );
    // A read carries `request_key: null` (the key stays, its value is null).
    let mut read = dl_json::parse(READ_FRAME).unwrap();
    if let Value::Object(o) = &mut read {
        o.insert("id", op_id(4));
    }
    let read = dl_json::to_string(&read);
    let mm_pms = custom_op(&op_id(5), &[("target_db", "MM_PMS".into())]);
    let cloud = FakeCloud::start(
        "CODE-1",
        vec![
            Session::frames(vec![keyed], End::Close(1011)),
            // A migrate frame from a cloud on the old contract is ignored, not fatal.
            Session::frames(
                vec![MIGRATE_FRAME.to_owned(), replay_hit, replay_miss, read],
                End::Hold,
            ),
            Session::frames(vec![mm_pms], End::Hold),
        ],
    );
    let cfg = support::write_config(&dir, &cloud.base, Some("CODE-1"));
    let exec = FakeExec::new(Duration::ZERO);
    let mut r = rig(module(exec.clone()), section(&cfg));
    let st = r.tick_until(5000, |s| s.state == ModuleState::Running);
    assert_eq!(st.state, ModuleState::Running, "{st:?}");
    let seen = cloud.wait(10_000, |s| s.results.len() == 4);
    assert!(seen.bad.is_empty(), "{:?}", seen.bad);
    assert_eq!(
        seen.results.len(),
        4,
        "closes {:?} results {:?}",
        seen.closes,
        seen.results
    );

    let hello = &seen.hello_frames[0];
    assert_eq!(hello.get("schema_version").and_then(Value::as_i64), Some(0));
    assert_eq!(hello.get("contract_max").and_then(Value::as_i64), Some(1));
    let ops: Vec<&str> = hello
        .get("ops")
        .and_then(Value::as_array)
        .expect("hello.ops")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        ops,
        [
            "bo.arap.apAccount@1",
            "bo.arap.apAccounts@1",
            "bo.arap.apAgeing@1",
            "bo.arap.apDocument@1",
            "bo.arap.apDocumentLines@1",
            "bo.arap.apDocuments@1",
            "bo.arap.apStatement@1",
            "bo.arap.arAccount@1",
            "bo.arap.arAccounts@1",
            "bo.arap.arAgeing@1",
            "bo.arap.arDocument@1",
            "bo.arap.arDocumentLines@1",
            "bo.arap.arDocuments@1",
            "bo.arap.arStatement@1",
            "bo.arap.glPost@1",
            "bo.arap.glUnpost@1",
            "bo.arap.masterLists@1",
            "bo.arap.memberList@1",
            "bo.arap.memberRelation@1",
            "bo.arap.memberStatus@1",
            "bo.arap.memberTitle@1",
            "bo.arap.rebalance@1",
            "bo.auth.clerk@1",
            "bo.auth.functions@1",
            "bo.auth.permissions@1",
            "bo.cb.accounts@1",
            "bo.cb.bankAccountForm@1",
            "bo.cb.bankAccountSave@1",
            "bo.cb.bankCreate@1",
            "bo.cb.bankEdit@1",
            "bo.cb.bankUpdate@1",
            "bo.cb.banks@1",
            "bo.cb.ledger@1",
            "bo.cb.loan@1",
            "bo.cb.loanContractSave@1",
            "bo.cb.loanDrawdownSave@1",
            "bo.cb.loanEdit@1",
            "bo.cb.loanTypeSave@1",
            "bo.cb.loans@1",
            "bo.fa.adjust@1",
            "bo.fa.assets@1",
            "bo.fa.batch@1",
            "bo.fa.departments@1",
            "bo.fa.dispose@1",
            "bo.fa.import@1",
            "bo.fa.locations@1",
            "bo.fa.post@1",
            "bo.faDetail.asset@1",
            "bo.faDetail.items@1",
            "bo.foTrn.codes@1",
            "bo.foTrn.lines@1",
            "bo.gl.analysis@1",
            "bo.gl.budget@1",
            "bo.gl.budgetDelete@1",
            "bo.gl.budgetSave@1",
            "bo.gl.coa@1",
            "bo.gl.journal@1",
            "bo.gl.labelSave@1",
            "bo.gl.ledger@1",
            "bo.gl.ledgerAccounts@1",
            "bo.gl.linkSave@1",
            "bo.gl.periods@1",
            "bo.gl.stsCodeDelete@1",
            "bo.gl.stsCodeSave@1",
            "bo.gl.stsOrder@1",
            "bo.gl.tbByDept@1",
            "bo.gl.trnCodes@1",
            "bo.gl.voucher@1",
            "bo.gl.voucherAccount@1",
            "bo.gl.vouchers@1",
            "bo.inv.balance@1",
            "bo.inv.catalog@1",
            "bo.inv.catalogDelete@1",
            "bo.inv.catalogSave@1",
            "bo.inv.consDelete@1",
            "bo.inv.consItemCost@1",
            "bo.inv.consSave@1",
            "bo.inv.consVoucher@1",
            "bo.inv.consVouchers@1",
            "bo.inv.countApplies@1",
            "bo.inv.countApply@1",
            "bo.inv.countApplyPreview@1",
            "bo.inv.countCreate@1",
            "bo.inv.countDelete@1",
            "bo.inv.countReopen@1",
            "bo.inv.countSave@1",
            "bo.inv.countSession@1",
            "bo.inv.countSessions@1",
            "bo.inv.document@1",
            "bo.inv.documents@1",
            "bo.inv.importApply@1",
            "bo.inv.importPreview@1",
            "bo.inv.issue@1",
            "bo.inv.issueDelete@1",
            "bo.inv.issueItems@1",
            "bo.inv.issueSave@1",
            "bo.inv.issues@1",
            "bo.inv.item@1",
            "bo.inv.itemActive@1",
            "bo.inv.itemForm@1",
            "bo.inv.itemSave@1",
            "bo.inv.itemSettings@1",
            "bo.inv.items@1",
            "bo.inv.minMax@1",
            "bo.inv.minMaxSave@1",
            "bo.inv.postCheck@1",
            "bo.inv.postLogs@1",
            "bo.inv.postPending@1",
            "bo.inv.postReopen@1",
            "bo.inv.postVoucher@1",
            "bo.inv.priceApply@1",
            "bo.inv.priceDefs@1",
            "bo.inv.pricePreview@1",
            "bo.inv.priceSeed@1",
            "bo.inv.priceSet@1",
            "bo.inv.rcvAllocApply@1",
            "bo.inv.rcvAllocCheck@1",
            "bo.inv.rcvAllocLogs@1",
            "bo.inv.rcvAllocNo@1",
            "bo.inv.rcvAllocOptions@1",
            "bo.inv.rcvAssetRegApply@1",
            "bo.inv.rcvAssetRegCheck@1",
            "bo.inv.rcvAssetRegLines@1",
            "bo.inv.rcvAssetRegLogs@1",
            "bo.inv.rcvAssetRegOptions@1",
            "bo.inv.rcvEntries@1",
            "bo.inv.rcvEntry@1",
            "bo.inv.rcvEntryDelete@1",
            "bo.inv.rcvEntryHeader@1",
            "bo.inv.rcvEntryItems@1",
            "bo.inv.rcvEntrySave@1",
            "bo.inv.rcvPostCheck@1",
            "bo.inv.rcvPostList@1",
            "bo.inv.rcvPostLoadBack@1",
            "bo.inv.rcvPostLogs@1",
            "bo.inv.rcvPostRun@1",
            "bo.inv.stockCard@1",
            "bo.inv.stockInterface@1",
            "bo.inv.transfer@1",
            "bo.inv.transferDelete@1",
            "bo.inv.transferItems@1",
            "bo.inv.transferSave@1",
            "bo.inv.transfers@1",
            "bo.inv.warehouses@1",
            "bo.isInvoice.lineCounts@1",
            "bo.isInvoice.list@1",
            "bo.isInvoice.scope@1",
            "bo.isVoucher.client@1",
            "bo.isVoucher.form@1",
            "bo.pur.clerknames@1",
            "bo.pur.departments@1",
            "bo.pur.departmentsec@1",
            "bo.pur.itemclasses@1",
            "bo.pur.itemgroups@1",
            "bo.pur.items@1",
            "bo.pur.itemsubgroups@1",
            "bo.pur.locations@1",
            "bo.pur.number.create@1",
            "bo.pur.po@1",
            "bo.pur.pofinlog@1",
            "bo.pur.polines@1",
            "bo.pur.porcv@1",
            "bo.pur.pr@1",
            "bo.pur.pr.approve@1",
            "bo.pur.pr.assignLine@1",
            "bo.pur.pr.assignSend@1",
            "bo.pur.pr.back@1",
            "bo.pur.pr.cancel@1",
            "bo.pur.pr.changeText@1",
            "bo.pur.pr.create@1",
            "bo.pur.pr.deleteHeld@1",
            "bo.pur.pr.deleteLine@1",
            "bo.pur.pr.hold@1",
            "bo.pur.pr.notAllow@1",
            "bo.pur.pr.recreate@1",
            "bo.pur.pr.reissue@1",
            "bo.pur.pr.reissueHeld@1",
            "bo.pur.pr.send@1",
            "bo.pur.pr.splitLine@1",
            "bo.pur.pr.splitPr@1",
            "bo.pur.pr.update@1",
            "bo.pur.prhidden@1",
            "bo.pur.prholds@1",
            "bo.pur.prlines@1",
            "bo.pur.rcvheaders@1",
            "bo.pur.rvc@1",
            "bo.pur.stockinterface@1",
            "bo.pur.taxes@1",
            "bo.pur.units@1",
            "bo.pur.vendorcontracts@1",
            "bo.pur.vendorprices@1",
            "bo.pur.vendors@1",
            "bo.purCfg.budgetDelete@1",
            "bo.purCfg.budgetSave@1",
            "bo.purCfg.budgets@1",
            "bo.purCfg.classLevelSet@1",
            "bo.purCfg.itemLevelSet@1",
            "bo.purCfg.itemLevels@1",
            "bo.purCfg.paramSet@1",
            "bo.purCfg.params@1",
            "bo.purCfg.priceLevelDelete@1",
            "bo.purCfg.priceLevelSave@1",
            "bo.purCfg.priceLevels@1",
            "bo.purCfg.staff@1",
            "bo.purCfg.staffDelete@1",
            "bo.purCfg.staffSave@1",
            "bo.purEml.approvalDue@1",
            "bo.purEml.approvalSent@1",
            "bo.purEml.log@1",
            "bo.purEml.poQueue@1",
            "bo.purEml.poSent@1",
            "bo.purEml.status@1",
            "bo.purInt.cost@1",
            "bo.purInt.minibarFacts@1",
            "bo.purMl.applyPrices@1",
            "bo.purMl.approve@1",
            "bo.purMl.create@1",
            "bo.purMl.facts@1",
            "bo.purMl.itemPick@1",
            "bo.purMl.itemQuotes@1",
            "bo.purMl.lineCreate@1",
            "bo.purMl.lineDelete@1",
            "bo.purMl.lineUpdate@1",
            "bo.purMl.linesAddAll@1",
            "bo.purMl.log@1",
            "bo.purMl.search@1",
            "bo.purMl.toPr@1",
            "bo.purMl.update@1",
            "bo.purMl.vendors@1",
            "bo.purMst.lastPrice@1",
            "bo.purMst.minMax@1",
            "bo.purMst.onHand@1",
            "bo.purPo.cancel@1",
            "bo.purPo.candidates@1",
            "bo.purPo.changeDueDate@1",
            "bo.purPo.create@1",
            "bo.purPo.createManual@1",
            "bo.purPo.facts@1",
            "bo.purPo.finish@1",
            "bo.purPo.linesAdd@1",
            "bo.purPo.linesDelete@1",
            "bo.purPo.markPrinted@1",
            "bo.purPo.reassign@1",
            "bo.purPo.recreate@1",
            "bo.purPo.settings@1",
            "bo.purPrPic.add@1",
            "bo.purPrPic.get@1",
            "bo.purPrPic.list@1",
            "bo.purPrPic.remove@1",
            "bo.purPrRd.deleteLog@1",
            "bo.purPrRd.formOptions@1",
            "bo.purPrRd.held@1",
            "bo.purPrRd.itemPick@1",
            "bo.purPrRd.log@1",
            "bo.purPrRd.logs@1",
            "bo.purPrRd.pending@1",
            "bo.purRcp.facts@1",
            "bo.purRcp.stock@1",
            "bo.purRcv.allocApply@1",
            "bo.purRcv.allocAudit@1",
            "bo.purRcv.allocFacts@1",
            "bo.purRcv.allocLogs@1",
            "bo.purRcv.allocOptions@1",
            "bo.purRcv.apDraft@1",
            "bo.purRcv.assetRegApply@1",
            "bo.purRcv.assetRegAudit@1",
            "bo.purRcv.assetRegFacts@1",
            "bo.purRcv.assetRegLines@1",
            "bo.purRcv.assetRegLogs@1",
            "bo.purRcv.assetRegOptions@1",
            "bo.purRcv.audit@1",
            "bo.purRcv.draftSource@1",
            "bo.purRcv.entryAudit@1",
            "bo.purRcv.entryDelete@1",
            "bo.purRcv.entryDetail@1",
            "bo.purRcv.entryHeader@1",
            "bo.purRcv.entryItems@1",
            "bo.purRcv.entryList@1",
            "bo.purRcv.entrySave@1",
            "bo.purRcv.handoff@1",
            "bo.purRcv.handoffs@1",
            "bo.purRcv.po@1",
            "bo.purRcv.post@1",
            "bo.purRcv.postAudit@1",
            "bo.purRcv.postFacts@1",
            "bo.purRcv.postLoadBack@1",
            "bo.purRcv.postLogs@1",
            "bo.purRcv.postReceipts@1",
            "bo.purRcv.queue@1",
            "bo.purSec.boUsers@1",
            "bo.purSec.clerkHotelsApply@1",
            "bo.purSec.clerkLevelDelete@1",
            "bo.purSec.clerkLevelSave@1",
            "bo.purSec.clerkLevels@1",
            "bo.purSec.deptScopeApply@1",
            "bo.purSec.hotelDelete@1",
            "bo.purSec.hotelSave@1",
            "bo.purSec.hotels@1",
            "bo.purSec.locationScopeApply@1",
            "bo.purSec.options@1",
            "bo.purSec.prGroupDelete@1",
            "bo.purSec.prGroupMembersApply@1",
            "bo.purSec.prGroupSave@1",
            "bo.purSec.prGroups@1",
            "bo.purSec.scopes@1",
            "bo.purSec.signatureClear@1",
            "bo.purSec.signatureImage@1",
            "bo.purSec.signatureSave@1",
            "bo.purSec.signatures@1",
            "bo.purStr.approve@1",
            "bo.purStr.create@1",
            "bo.purStr.facts@1",
            "bo.purStr.get@1",
            "bo.purStr.lineDelete@1",
            "bo.purStr.lineSave@1",
            "bo.purStr.linesAdd@1",
            "bo.purStr.options@1",
            "bo.purStr.postedGet@1",
            "bo.purStr.postedSearch@1",
            "bo.purStr.reject@1",
            "bo.purStr.search@1",
            "bo.purStr.submit@1",
            "bo.purStr.update@1",
            "bo.purVnd.assign@1",
            "bo.purVnd.assignLog@1",
            "bo.purVnd.clientSave@1",
            "bo.purVnd.clients@1",
            "bo.purVnd.mlSyncCount@1",
            "bo.purVnd.priceDelete@1",
            "bo.purVnd.priceFacts@1",
            "bo.purVnd.prices@1",
            "bo.purVndContract.alerts@1",
            "bo.purVndContract.create@1",
            "bo.purVndContract.delete@1",
            "bo.purVndContract.list@1",
            "bo.purVndContract.paymentCreate@1",
            "bo.purVndContract.paymentDelete@1",
            "bo.purVndContract.paymentPaid@1",
            "bo.purVndContract.paymentUpdate@1",
            "bo.purVndContract.update@1",
            "bo.purVndPortal.accountChange@1",
            "bo.purVndPortal.accounts@1",
            "bo.purVndPortal.ack@1",
            "bo.purVndPortal.acks@1",
            "bo.purVndPortal.decide@1",
            "bo.purVndPortal.invite@1",
            "bo.purVndPortal.po@1",
            "bo.purVndPortal.pos@1",
            "bo.purVndPortal.priceList@1",
            "bo.purVndPortal.session@1",
            "bo.purVndPortal.signInRequest@1",
            "bo.purVndPortal.signInVerify@1",
            "bo.purVndPortal.signOut@1",
            "bo.purVndQuote.attachment@1",
            "bo.purVndQuote.attachmentAdd@1",
            "bo.purVndQuote.attachmentDelete@1",
            "bo.purVndQuote.create@1",
            "bo.purVndQuote.delete@1",
            "bo.purVndQuote.search@1",
            "bo.purVndQuote.update@1",
            "fo.arrivals.expected@1",
            "fo.availability.chart@1",
            "fo.availability.contractStatus@1",
            "fo.availability.source@1",
            "fo.availability.sourceV2@1",
            "fo.availability.summary@1",
            "fo.clerk.login@1",
            "fo.clerk.rights.get@1",
            "fo.client.picks@1",
            "fo.dashboard.currentStatus@1",
            "fo.dashboard.forecast@1",
            "fo.dashboard.houseMix@1",
            "fo.dashboard.revenue@1",
            "fo.dashboard.rooms@1",
            "fo.dashboard.segments@1",
            "fo.dashboard.today@1",
            "fo.departures.expected@1",
            "fo.departures.onDate@1",
            "fo.deposit.byFolio@1",
            "fo.deposit.codes@1",
            "fo.deposit.folios@1",
            "fo.deposit.transactions@1",
            "fo.discrepancy.blockFolios@1",
            "fo.discrepancy.occupiedFolios@1",
            "fo.discrepancy.rooms@1",
            "fo.folio.detail@1",
            "fo.folio.windowLines@1",
            "fo.group.search@1",
            "fo.groups.online@1",
            "fo.hkInOut.arrivals@1",
            "fo.hkInOut.checkLog@1",
            "fo.hkInOut.departures@1",
            "fo.hkmsg.received@1",
            "fo.hkmsg.sent@1",
            "fo.hotelDate.get@1",
            "fo.houseFrame.discrepancy@1",
            "fo.houseFrame.forecast@1",
            "fo.houseFrame.housekeeping@1",
            "fo.houseFrame.movement@1",
            "fo.houseFrame.projection@1",
            "fo.housekeeping.blocks@1",
            "fo.housekeeping.duty@1",
            "fo.housekeeping.oos@1",
            "fo.housekeeping.rooms@1",
            "fo.housekeeping.staff@1",
            "fo.inhouse.folioRows@1",
            "fo.inhouse.foliosArriving@1",
            "fo.inhouse.foliosInHouse@1",
            "fo.inhouse.guestsArriving@1",
            "fo.inhouse.guestsInHouse@1",
            "fo.inhouse.list@1",
            "fo.itemPosted.byDay@1",
            "fo.itemPosted.byFolio@1",
            "fo.itemPosted.byRef@1",
            "fo.lookup.allotmentDays@1",
            "fo.lookup.allotments@1",
            "fo.lookup.arBalances@1",
            "fo.lookup.arClients@1",
            "fo.lookup.balanceCodes@1",
            "fo.lookup.billConfig@1",
            "fo.lookup.billConfigInfo@1",
            "fo.lookup.cgCategories@1",
            "fo.lookup.clerkPermissions@1",
            "fo.lookup.clerkPermissionsByClerk@1",
            "fo.lookup.clients@1",
            "fo.lookup.cnfList@1",
            "fo.lookup.crReports@1",
            "fo.lookup.crRptGroups@1",
            "fo.lookup.currencies@1",
            "fo.lookup.deniedReasons@1",
            "fo.lookup.extraBedInv@1",
            "fo.lookup.folioLogDef@1",
            "fo.lookup.foliosOfOtherHotels@1",
            "fo.lookup.forexRates@1",
            "fo.lookup.functions@1",
            "fo.lookup.globalParamRows@1",
            "fo.lookup.hkStaff@1",
            "fo.lookup.hotel@1",
            "fo.lookup.hotelDailyNotes@1",
            "fo.lookup.hotelParameterDates@1",
            "fo.lookup.houseFolios@1",
            "fo.lookup.houseRooms@1",
            "fo.lookup.jobDefs@1",
            "fo.lookup.lostFound@1",
            "fo.lookup.nightAuditStatus@1",
            "fo.lookup.nightPackJobs@1",
            "fo.lookup.ownerExpCodes@1",
            "fo.lookup.ownerFocArrivals@1",
            "fo.lookup.ownerFocDepartures@1",
            "fo.lookup.ownerRooms@1",
            "fo.lookup.packages@1",
            "fo.lookup.posRvcs@1",
            "fo.lookup.posTables@1",
            "fo.lookup.printerParams@1",
            "fo.lookup.publicAreas@1",
            "fo.lookup.reportSecurity@1",
            "fo.lookup.residenceFolios@1",
            "fo.lookup.residenceGuests@1",
            "fo.lookup.roomBudget@1",
            "fo.lookup.roomList@1",
            "fo.lookup.roomOos@1",
            "fo.lookup.roomOwners@1",
            "fo.lookup.roomSurcharges@1",
            "fo.lookup.salesAccounts@1",
            "fo.lookup.serviceBookings@1",
            "fo.lookup.serviceDefs@1",
            "fo.lookup.serviceUnits@1",
            "fo.lookup.taClasses@1",
            "fo.lookup.wakeupDatabase@1",
            "fo.lookup.wakeups@1",
            "fo.lookup.wakeupsByDay@1",
            "fo.lookup.wakeupsByFolio@1",
            "fo.lookup.wsParameters@1",
            "fo.masterdata.balancecode@1",
            "fo.masterdata.balanceorder@1",
            "fo.masterdata.benefit@1",
            "fo.masterdata.bookby@1",
            "fo.masterdata.bookstatus@1",
            "fo.masterdata.breakfastcode@1",
            "fo.masterdata.buildings@1",
            "fo.masterdata.cancelreason@1",
            "fo.masterdata.clerk@1",
            "fo.masterdata.clerkgroup@1",
            "fo.masterdata.commentcode@1",
            "fo.masterdata.company@1",
            "fo.masterdata.country@1",
            "fo.masterdata.creditcardtype@1",
            "fo.masterdata.cruises@1",
            "fo.masterdata.currency@1",
            "fo.masterdata.depositcode@1",
            "fo.masterdata.floor@1",
            "fo.masterdata.functionroom@1",
            "fo.masterdata.functionroomtype@1",
            "fo.masterdata.geographic1@1",
            "fo.masterdata.geographic2@1",
            "fo.masterdata.groupstatus@1",
            "fo.masterdata.grouptype@1",
            "fo.masterdata.interest@1",
            "fo.masterdata.itemgroup@1",
            "fo.masterdata.items@1",
            "fo.masterdata.itemunit@1",
            "fo.masterdata.language@1",
            "fo.masterdata.mailing@1",
            "fo.masterdata.marketbusiness@1",
            "fo.masterdata.marketchannel@1",
            "fo.masterdata.marketsegment@1",
            "fo.masterdata.mbrinterest@1",
            "fo.masterdata.meal@1",
            "fo.masterdata.membercategory@1",
            "fo.masterdata.membertype@1",
            "fo.masterdata.origin@1",
            "fo.masterdata.packagecode@1",
            "fo.masterdata.party@1",
            "fo.masterdata.payment@1",
            "fo.masterdata.paymentmode@1",
            "fo.masterdata.paymenttype@1",
            "fo.masterdata.profiletype@1",
            "fo.masterdata.purpose@1",
            "fo.masterdata.ratereason@1",
            "fo.masterdata.reportinfo@1",
            "fo.masterdata.roomattributes@1",
            "fo.masterdata.roomexposures@1",
            "fo.masterdata.rooms@1",
            "fo.masterdata.roomtypes@1",
            "fo.masterdata.salesaction@1",
            "fo.masterdata.salesresult@1",
            "fo.masterdata.servicecharge@1",
            "fo.masterdata.specialservice@1",
            "fo.masterdata.specialtax@1",
            "fo.masterdata.state@1",
            "fo.masterdata.tax@1",
            "fo.masterdata.title@1",
            "fo.masterdata.transactioncodes@1",
            "fo.masterdata.transactiontype@1",
            "fo.masterdata.transfertype@1",
            "fo.masterdata.trnautopost@1",
            "fo.masterdata.vip@1",
            "fo.masterdata.wings@1",
            "fo.pos.post@1",
            "fo.procReport.birthdays@1",
            "fo.procReport.checkoutToday@1",
            "fo.procReport.inHouseGuests@1",
            "fo.procReport.regForeigners@1",
            "fo.procReport.roomDiscrepancy@1",
            "fo.purInt.minibar@1",
            "fo.purInt.stockLinks@1",
            "fo.ratecodes.list@1",
            "fo.report.guestStatsBySegment@1",
            "fo.report.production@1",
            "fo.report.productionRevenue@1",
            "fo.report.roomTypeOccupancy@1",
            "fo.reservation.list@1",
            "fo.reservation.listFigures@1",
            "fo.revenue.facts@2",
            "fo.roomplan.bars@1",
            "fo.roomplan.rooms@1",
            "fo.search.folioByConfirm@1",
            "fo.search.folioByNum@1",
            "fo.search.foliosByArrival@1",
            "fo.search.foliosByDeparture@1",
            "fo.search.foliosByGroup@1",
            "fo.search.foliosByStatus@1",
            "fo.search.foliosByStatusArrival@1",
            "fo.search.profileNation@1",
            "fo.settings.globalParam@1",
            "fo.walkin.folios@1",
            "fo.walkin.rooms@1",
            "pos.cashier.byInitial@1",
            "pos.cashier.login@1",
            "pos.check.close@1",
            "pos.check.detail@1",
            "pos.check.list@1",
            "pos.check.open@1",
            "pos.check.pay@1",
            "pos.check.postItem@1",
            "pos.check.send@1",
            "pos.clerk.permissions@1",
            "pos.dashboard.revenue@1",
            "pos.meal.periods@1",
            "pos.menu.items@1",
            "pos.menu.tree@1",
            "pos.outbox.claim@1",
            "pos.outbox.complete@1",
            "pos.outbox.source@1",
            "pos.outlets.list@1",
            "pos.purRcp.recipe@1",
            "pos.purRcp.recipes@1",
            "pos.shift.payments@1",
            "pos.tender.modes@1",
        ]
    );

    let f = &seen.result_frames;
    assert_eq!(f.len(), 4, "{f:?}");
    let first = result(f, &op_id(1));
    assert_eq!(first.get("status").and_then(Value::as_str), Some("applied"));
    assert_eq!(first.get("replayed"), None);
    let hit = result(f, &op_id(2));
    assert_eq!(hit.get("status").and_then(Value::as_str), Some("applied"));
    assert_eq!(hit.get("replayed").and_then(Value::as_bool), Some(true));
    let miss = result(f, &op_id(3));
    assert_eq!(miss.get("status").and_then(Value::as_str), Some("rejected"));
    assert_eq!(err_code(miss), Some(wire::ERR_REQUEST_KEY_UNKNOWN));
    let read = result(f, &op_id(4));
    assert_eq!(read.get("status").and_then(Value::as_str), Some("applied"));
    // Only the keyed write and the read ran; both replays were answered by the journal.
    assert_eq!(exec.started(), 2);

    let status = dl_json::parse(&r.command("pms.status").output).unwrap();
    let journal = status.get("journal").expect("journal");
    assert_eq!(journal.get("entries").and_then(Value::as_u64), Some(1));
    assert_eq!(journal.get("full").and_then(Value::as_bool), Some(false));
    let ops = status.get("ops").and_then(Value::as_array).expect("ops");
    assert_eq!(ops.len(), 589);

    // An op for a database outside SMILE_FO/POS/BO is a bad frame: the agent closes.
    assert!(r.command("pms.reconnect").ok);
    let seen = cloud.wait(5000, |s| s.closes.contains(&wire::CLOSE_BAD_FRAME));
    assert!(
        seen.closes.contains(&wire::CLOSE_BAD_FRAME),
        "{:?}",
        seen.closes
    );
    assert_eq!(seen.results.len(), 4);
    assert_eq!(exec.started(), 2);
    r.stop();
}
