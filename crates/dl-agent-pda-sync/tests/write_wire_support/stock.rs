//! The master, meal check, tip group and stock scenarios of `registry_write_wire` (RT-2017 R6c).

use dl_agent_pda_sync::contracts::cashier;

use super::{PIN_KEY, Scenario, V, done, framed, one, rows, sets};

/// 2026-11-24 as days since 1900-01-01.
const DAY: i32 = 46_348;

fn ok() -> Vec<u8> {
    one(V::I4(1))
}

/// `Pda_TxnStockMap` of store 3: SMILE_BO, store RVC 5, consumption RVC 6.
fn map() -> Vec<u8> {
    rows(
        &[
            "StoreCode",
            "BoDatabase",
            "StoreRvc",
            "WithRvc",
            "DeptCode",
            "JType",
        ],
        &[&[
            V::I4(3),
            V::S("SMILE_BO"),
            V::I4(5),
            V::I4(6),
            V::S("D1"),
            V::S("J1"),
        ]],
    )
}

fn settings() -> Vec<u8> {
    rows(
        &["Cost", "InvPeriod", "GlPeriod"],
        &[&[V::I4(0), V::I4(202_611), V::I4(202_611)]],
    )
}

fn ledger() -> Vec<Vec<u8>> {
    vec![
        rows(&["Ready", "HasTypes"], &[&[V::I4(1), V::I4(1)]]),
        one(V::I4(3)),
        rows(
            &["ITrnCode", "ITrnSub", "Lines"],
            &[&[V::I4(200), V::I4(70), V::I(4)]],
        ),
    ]
}

fn post_parameters() -> Vec<u8> {
    rows(
        &["Name", "Type"],
        &[
            &[V::S("@vSeq"), V::S("bigint")],
            &[V::S("@IsSale"), V::S("bit")],
            &[V::S("@UserName"), V::S("varchar")],
        ],
    )
}

fn posted() -> Vec<u8> {
    rows(
        &["PdaCheck", "Rc", "Left"],
        &[&[V::I4(1), V::I4(0), V::I4(0)]],
    )
}

fn with(mut head: Vec<Vec<u8>>, tail: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    head.extend(tail);
    head
}

/// A sealed PIN of clerk `key` under [`PIN_KEY`].
fn sealed(key: &str) -> String {
    cashier::seal_pin(&PIN_KEY, key, "4321", [1; 12]).expect("a sealed PIN")
}

pub fn scenarios() -> Vec<Scenario> {
    vec![
        framed(
            "txn.stock_deplete",
            "txn.stock_deplete",
            r#"{"rvc":4,"check_no":9001,"version":1,"business_date":"2026-11-24","lines":[{"item_code":"A1","store_code":3,"qty":2}],"actor":"cloud"}"#,
            with(
                with(vec![done(0), done(0), map(), ok()], ledger()),
                vec![
                    one(V::I4(2)),
                    settings(),
                    done(0),
                    post_parameters(),
                    one(V::I(901)),
                    posted(),
                    done(0),
                    done(1),
                    done(1),
                ],
            ),
            &[
                "DECLARE @J varchar(20)",
                "EXEC @rc = [SMILE_BO].dbo.INVUpdateGLAvg",
                "INSERT INTO dbo.Pda_TxnStockHeld (",
                "UPDATE dbo.Pda_TxnApplied SET Version",
            ],
        ),
        framed(
            "txn.stock_restore",
            "txn.stock_restore",
            r#"{"rvc":4,"check_no":9001,"version":2,"reason":"bill voided","actor":"cloud"}"#,
            with(
                with(
                    vec![
                        done(0),
                        rows(
                            &["ItemCode", "StoreCode", "Qty", "BusinessDate"],
                            &[&[V::S("A1"), V::I4(3), V::I(2), V::Dt(DAY)]],
                        ),
                        map(),
                        ok(),
                    ],
                    ledger(),
                ),
                vec![
                    one(V::I4(2)),
                    rows(
                        &["Cost", "InvPeriod", "GlPeriod"],
                        &[&[V::I4(0), V::I4(202_601), V::I4(202_601)]],
                    ),
                    done(0),
                    post_parameters(),
                    one(V::I(902)),
                    posted(),
                    done(1),
                    done(1),
                ],
            ),
            &[
                "DECLARE @J varchar(20)",
                "EXEC @rc = [SMILE_BO].dbo.INVUpdateGLAvg",
                "DELETE FROM dbo.Pda_TxnStockHeld",
                "UPDATE dbo.Pda_TxnApplied SET Version",
            ],
        ),
        framed(
            "txn.stock_count",
            "txn.stock_count",
            r#"{"rvc":4,"count_no":21,"version":1,"business_date":"2026-11-24","store_code":3,"lines":[{"item_code":"A1","counted_qty":7}],"actor":"cloud"}"#,
            with(vec![done(0), map(), ok()], ledger())
                .into_iter()
                .chain(vec![
                    ok(),
                    one(V::I4(2)),
                    ok(),
                    settings(),
                    done(0),
                    post_parameters(),
                    sets(&[
                        rows(
                            &["SessionSeq", "VSeq", "VoucherNo"],
                            &[&[V::I(41), V::I(903), V::S("KK0001")]],
                        ),
                        rows(
                            &["ICode", "SystemQty", "CountedQty"],
                            &[&[V::S("A1"), V::I(5), V::I(7)]],
                        ),
                    ]),
                    posted(),
                    done(1),
                ])
                .collect(),
            &[
                "N'count:'",
                "EXEC @rc = [SMILE_BO].dbo.INVUpdateGLAvg",
                "UPDATE dbo.Pda_TxnApplied SET Version",
            ],
        ),
        framed(
            "txn.stock_issue",
            "txn.stock_issue",
            r#"{"rvc":4,"issue_no":23,"version":1,"business_date":"2026-11-24","store_code":3,"with_store_code":null,"lines":[{"item_code":"A1","qty":1}],"reason":null,"actor":"cloud"}"#,
            with(
                with(
                    with(with(vec![done(0), map(), ok()], ledger()), ledger()),
                    vec![
                        one(V::I4(2)),
                        one(V::I4(0)),
                        one(V::I4(1)),
                        settings(),
                        done(0),
                    ],
                ),
                vec![
                    post_parameters(),
                    one(V::I(904)),
                    posted(),
                    rows(
                        &["VoucherNo", "VRef", "ICode", "TrnQty", "Rvc", "WithRvc"],
                        &[&[
                            V::S("PX0001"),
                            V::S("Cloud issue 23"),
                            V::S("A1"),
                            V::I(-1),
                            V::I4(5),
                            V::I4(6),
                        ]],
                    ),
                    done(1),
                ],
            ),
            &[
                "DECLARE @J varchar(20)",
                "EXEC @rc = [SMILE_BO].dbo.INVUpdateGLAvg",
                "UPDATE dbo.Pda_TxnApplied SET Version",
            ],
        ),
        framed(
            "txn.stock_receipt",
            "txn.stock_receipt",
            r#"{"rvc":4,"receipt_no":22,"version":1,"business_date":"2026-11-24","store_code":3,"vendor_code":701,"lines":[{"item_code":"A1","qty":10,"unit_price":15000}],"actor":"cloud"}"#,
            with(vec![done(0), map(), ok()], ledger())
                .into_iter()
                .chain(vec![
                    ok(),
                    rows(
                        &["Name"],
                        &[&[V::S("@VNo")], &[V::S("@VPeriod")], &[V::S("@UpdateBy")]],
                    ),
                    one(V::S("RCV")),
                    rows(
                        &["ITrnCode", "ITrnSub", "Lines"],
                        &[&[V::I4(100), V::I4(10), V::I(2)]],
                    ),
                    ok(),
                    settings(),
                    done(0),
                    ok(),
                    rows(
                        &["PdaCheck", "Rc", "Seq", "Left", "Posted", "Trn"],
                        &[&[V::I4(1), V::I4(0), V::I(51), V::I4(0), V::I4(1), V::I4(1)]],
                    ),
                    rows(
                        &[
                            "VoucherNo",
                            "VRef",
                            "Vendor",
                            "ICode",
                            "Qty",
                            "Amount",
                            "Store",
                        ],
                        &[&[
                            V::S("PNK0001"),
                            V::S("Cloud receipt 22"),
                            V::I(701),
                            V::S("A1"),
                            V::I(10),
                            V::I(150_000),
                            V::I4(5),
                        ]],
                    ),
                    done(1),
                ])
                .collect(),
            &[
                "DECLARE @VType varchar(5)",
                "UPDATE dbo.Pda_TxnApplied SET Version",
            ],
        ),
        framed(
            "pos.meal_check_post",
            "pos.meal_check_post",
            r#"{"rvc":4,"usage_id":11,"meal_date":"2026-11-24","meal_period":1,"folio_num":5001,"package_code":"BF","qty":2,"trn_code":50,"trn_sub":1,"clerk":"AN","reverses":null}"#,
            vec![
                ok(),
                one(V::S("SMILE_FO")),
                ok(),
                rows(&["Seq", "Late"], &[&[V::I(77), V::I4(0)]]),
            ],
            &["INSERT INTO dbo.POSMealCheck ("],
        ),
        framed(
            "pos.tip_group_sync",
            "pos.tip_group_sync",
            r#"{"rows":[{"item_class":1,"tip_class":"Bar"},{"item_class":2,"tip_class":"Kitchen"}]}"#,
            vec![ok(), done(2), done(2)],
            &["DELETE FROM dbo.TipGroup;", "INSERT INTO dbo.TipGroup ("],
        ),
        framed(
            "master.upsert (table_area create)",
            "master.upsert",
            r#"{"entity":"table_area","key":"4:7","fields":{"TableAreaName":"Patio"},"expected_hash":null,"actor":"cloud"}"#,
            vec![
                one(V::I4(0)),
                rows(
                    &["name"],
                    &[
                        &[V::S("TableArea")],
                        &[V::S("TableAreaName")],
                        &[V::S("RVC")],
                    ],
                ),
                done(0),
                done(1),
                rows(
                    &["name"],
                    &[
                        &[V::S("TableArea")],
                        &[V::S("TableAreaName")],
                        &[V::S("RVC")],
                    ],
                ),
                rows(
                    &["TableArea", "TableAreaName", "RVC"],
                    &[&[V::I4(7), V::S("Patio"), V::I4(4)]],
                ),
            ],
            &["INSERT INTO dbo.TableArea ("],
        ),
        framed(
            "master.upsert (cashier create)",
            "master.upsert",
            &format!(
                r#"{{"entity":"cashier","key":"AN2","fields":{{"name":"An Two","active":"1","security":"1","rvcs":"4","functions":"","pin_sealed":"{}","pin_key_id":"k1"}},"expected_hash":null,"actor":"cloud"}}"#,
                sealed("AN2")
            ),
            with(
                vec![
                    cashier_schema(),
                    done(0),
                    one(V::I4(0)),
                    done(1),
                    done(0),
                    done(1),
                    done(1),
                    done(1),
                    done(1),
                    done(1),
                    done(1),
                ],
                vec![
                    rows(
                        &["Initial", "FullName", "IsDisable", "Security", "TouchID"],
                        &[&[
                            V::S("AN2"),
                            V::S("An Two"),
                            V::B(false),
                            V::I4(1),
                            V::S("4321"),
                        ]],
                    ),
                    rows(&["RVC"], &[&[V::I4(4)]]),
                    done(0),
                ],
            ),
            &[
                "INSERT INTO dbo.CashierDef (",
                "INSERT INTO dbo.CashierRVC",
                "UPDATE dbo.ClerkPermission SET Allowed",
            ],
        ),
        framed(
            "master.upsert (table create)",
            "master.upsert",
            r#"{"entity":"table","key":"4:15","fields":{"Description":"Window","TableArea":"7","IsActive":"1"},"expected_hash":null,"actor":"cloud"}"#,
            table_create(),
            &["INSERT INTO dbo.TableList ("],
        ),
    ]
}

/// `dbo.CashierDef` as the schema probe reads it: every column the agent writes.
fn cashier_schema() -> Vec<u8> {
    let col = |n: &'static str, t: &'static str, nullable: bool| {
        [
            V::S(n),
            V::S(t),
            V::B(nullable),
            V::B(false),
            V::B(false),
            V::B(false),
        ]
    };
    let (a, b, c, d, e) = (
        col("Initial", "varchar", false),
        col("FullName", "nvarchar", true),
        col("IsDisable", "bit", true),
        col("Security", "int", true),
        col("TouchID", "varchar", true),
    );
    rows(
        &[
            "name",
            "type",
            "is_nullable",
            "is_identity",
            "is_computed",
            "has_default",
        ],
        &[&a, &b, &c, &d, &e],
    )
}

fn table_columns() -> Vec<u8> {
    rows(
        &["name"],
        &[
            &[V::S("TableNum")],
            &[V::S("Description")],
            &[V::S("TableArea")],
            &[V::S("RVC")],
            &[V::S("IsActive")],
        ],
    )
}

/// Table 15 of RVC 4 as the master read finds it.
pub fn table_row() -> Vec<u8> {
    rows(
        &["TableNum", "Description", "TableArea", "RVC", "IsActive"],
        &[&[V::S("15"), V::S("Window"), V::I4(7), V::I4(4), V::B(true)]],
    )
}

fn table_create() -> Vec<Vec<u8>> {
    vec![
        one(V::I4(0)),
        table_columns(),
        done(0),
        done(1),
        table_columns(),
        table_row(),
    ]
}

fn area_columns() -> Vec<u8> {
    rows(
        &["name"],
        &[
            &[V::S("TableArea")],
            &[V::S("TableAreaName")],
            &[V::S("RVC")],
        ],
    )
}

/// Area 7 of RVC 4 as the master read finds it.
fn area_row(name: &'static str) -> Vec<u8> {
    rows(
        &["TableArea", "TableAreaName", "RVC"],
        &[&[V::I4(7), V::S(name), V::I4(4)]],
    )
}

/// The rename of area 7 whose row hashes to `expected`.
pub fn area_update(expected: &str) -> Scenario {
    let payload = format!(
        r#"{{"entity":"table_area","key":"4:7","fields":{{"TableAreaName":"Garden"}},"expected_hash":"{expected}","actor":"cloud"}}"#
    );
    framed(
        "master.upsert (table_area update)",
        "master.upsert",
        &payload,
        vec![
            area_columns(),
            area_row("Patio"),
            done(1),
            area_columns(),
            area_row("Garden"),
        ],
        &["UPDATE dbo.TableArea SET TableAreaName = @TableAreaName"],
    )
}

/// The update of table 15 whose row hashes to `expected`: the read, the update, the read-back.
pub fn table_update(expected: &str) -> Scenario {
    let payload = format!(
        r#"{{"entity":"table","key":"4:15","fields":{{"IsActive":"0"}},"expected_hash":"{expected}","actor":"cloud"}}"#
    );
    framed(
        "master.upsert (table update)",
        "master.upsert",
        &payload,
        vec![
            table_columns(),
            table_row(),
            done(1),
            table_columns(),
            table_row(),
        ],
        &["UPDATE dbo.TableList SET Description = COALESCE"],
    )
}
