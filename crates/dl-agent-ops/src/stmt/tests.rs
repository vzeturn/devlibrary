use super::*;

fn ok() -> Stmt {
    Stmt::new(
        "mbr.room.list",
        "SMILE_FO",
        "SELECT RoomNo FROM Room WHERE RoomType = @rt",
    )
    .param(StmtParam::new("rt", StmtParamType::VarChar).size(10))
}

#[test]
fn a_valid_statement_registers_and_is_found_by_id() {
    let mut r = StmtRegistry::new();
    r.add(ok()).unwrap();
    assert_eq!(r.len(), 1);
    assert!(r.get("mbr.room.list").is_some());
    assert!(r.get("nope").is_none());
}

#[test]
fn the_pin_is_the_sha256_of_the_text_with_lf_line_endings() {
    let a = Stmt::new("a", "SMILE_FO", "SELECT 1\r\nFROM T");
    let b = Stmt::new("a", "SMILE_FO", "SELECT 1\nFROM T");
    assert_eq!(a.sha256(), b.sha256());
    assert_eq!(a.sha256(), crate::sha256_hex(b"SELECT 1\nFROM T"));
    let c = Stmt::new("a", "SMILE_FO", "SELECT 1\nFROM t");
    assert_ne!(a.sha256(), c.sha256(), "only line endings are normalised");
}

#[test]
fn the_pin_line_records_family_cross_db_hash_and_param_types() {
    let s = Stmt::new("pda.charge", "SMILE_POS", "UPDATE X SET a = @a, d = @d")
        .cross_db("SMILE_FO")
        .param(StmtParam::new("a", StmtParamType::Xml))
        .param(StmtParam::new("d", StmtParamType::DateTime).null());
    let line = s.pin_line();
    let cols: Vec<&str> = line.split('\t').collect();
    assert_eq!(cols[0], "pda.charge");
    assert_eq!(cols[1], "SMILE_POS");
    assert_eq!(cols[2], "SMILE_FO");
    assert_eq!(cols[3], s.sha256());
    assert_eq!(cols[4], "a:xml:max:0,d:datetime:max:1");
}

#[test]
fn rules_refuse_what_must_never_run() {
    let mut r = StmtRegistry::new();
    for (text, why) in [
        ("EXEC SMLExecRsSql @a", "smlexecrssql"),
        ("exec cleardatabase", "cleardatabase"),
        ("EXEC sp_sqlexec @a", "sp_sqlexec"),
        ("EXEC master..xp_cmdshell @a", "xp_"),
        ("EXEC sp_executesql @a", "sp_executesql"),
        ("", "empty"),
    ] {
        let e = r
            .add(Stmt::new("x", "SMILE_FO", text).param(StmtParam::new("a", StmtParamType::Int)))
            .unwrap_err();
        assert!(e.message.contains(why), "{text}: {e}");
    }
    assert!(r.is_empty());
    // xp_ inside another word is not an extended procedure.
    r.add(Stmt::new("y", "SMILE_FO", "SELECT Maxp_x FROM T"))
        .unwrap();
}

#[test]
fn sp_executesql_is_allowed_only_in_a_flagged_text() {
    let text = "IF COL_LENGTH('T','C') IS NOT NULL EXEC sp_executesql N'SELECT C FROM T'";
    assert!(Stmt::new("e", "SMILE_FO", text).validate().is_err());
    Stmt::new("e", "SMILE_FO", text)
        .executesql()
        .validate()
        .unwrap();
}

#[test]
fn id_family_params_and_cross_db_are_checked() {
    assert!(
        Stmt::new("bad id", "SMILE_FO", "SELECT 1")
            .validate()
            .is_err()
    );
    assert!(Stmt::new("a#b", "SMILE_FO", "SELECT 1").validate().is_err());
    assert!(Stmt::new("a", "MM_PMS", "SELECT 1").validate().is_err());
    assert!(
        Stmt::new("a", "SMILE_FO", "SELECT 1")
            .cross_db("SMILE_FO")
            .validate()
            .is_err()
    );
    assert!(
        Stmt::new("a", "SMILE_FO", "SELECT 1")
            .cross_db("OTHER")
            .validate()
            .is_err()
    );
    Stmt::new("a", "SMILE_FO", "SELECT 1")
        .cross_db("SMILE_POS")
        .validate()
        .unwrap();
    let unused =
        Stmt::new("a", "SMILE_FO", "SELECT 1").param(StmtParam::new("p", StmtParamType::Int));
    assert!(unused.validate().unwrap_err().message.contains("not used"));
    let dup = Stmt::new("a", "SMILE_FO", "SELECT @p")
        .param(StmtParam::new("p", StmtParamType::Int))
        .param(StmtParam::new("P", StmtParamType::Int));
    assert!(dup.validate().is_err());
}

#[test]
fn a_key_is_registered_once_and_variants_are_separate_entries() {
    let mut r = StmtRegistry::new();
    r.add(ok()).unwrap();
    assert!(r.add(ok()).unwrap_err().message.contains("twice"));
    r.add(Stmt::new("mbr.folio", "SMILE_FO", "SELECT A FROM Folio").variant("plain"))
        .unwrap();
    r.add(Stmt::new("mbr.folio", "SMILE_FO", "SELECT A, B FROM Folio").variant("withB"))
        .unwrap();
    assert!(
        r.variant("mbr.folio", "withB")
            .unwrap()
            .text
            .contains(", B")
    );
    assert!(
        r.get("mbr.folio").is_none(),
        "a variant has no default text"
    );
    assert_eq!(r.len(), 3);
}

#[test]
fn dynamic_database_names_are_validated_and_bracketed() {
    let s = Stmt::new(
        "einv.pic",
        "SMILE_FO",
        "SELECT Pic FROM {PictureDb}.dbo.Picture WHERE Id = @id",
    )
    .param(StmtParam::new("id", StmtParamType::Int))
    .dynamic_db("PictureDb");
    s.validate().unwrap();
    let names = |n: &str| BTreeMap::from([("PictureDb".to_owned(), n.to_owned())]);
    assert_eq!(
        s.render(&names("SMILE_Picture")).unwrap(),
        "SELECT Pic FROM [SMILE_Picture].dbo.Picture WHERE Id = @id"
    );
    for evil in ["a]; DROP TABLE x;--", "a b", "", "x.y", "a-b"] {
        assert!(s.render(&names(evil)).is_err(), "{evil}");
    }
    assert!(s.render(&BTreeMap::new()).is_err());
    // The pin is of the template, not of one site's name.
    assert!(s.pinned_text().contains("{PictureDb}"));
    // A placeholder must be declared, and a declaration must be used.
    let undeclared = Stmt::new("a", "SMILE_FO", "SELECT 1 FROM {Db}.dbo.T");
    assert!(undeclared.validate().is_err());
    let unused = Stmt::new("a", "SMILE_FO", "SELECT 1").dynamic_db("Db");
    assert!(unused.validate().is_err());
}

#[test]
fn the_type_names_round_trip_and_include_xml_and_datetime() {
    for t in [
        StmtParamType::Bit,
        StmtParamType::TinyInt,
        StmtParamType::SmallInt,
        StmtParamType::Int,
        StmtParamType::BigInt,
        StmtParamType::Float,
        StmtParamType::Decimal,
        StmtParamType::VarChar,
        StmtParamType::NVarChar,
        StmtParamType::Date,
        StmtParamType::DateTime,
        StmtParamType::DateTime2,
        StmtParamType::DateTimeOffset,
        StmtParamType::VarBinary,
        StmtParamType::Xml,
    ] {
        assert_eq!(StmtParamType::parse(t.name()), Some(t));
    }
    assert_eq!(StmtParamType::parse("sql_variant"), None);
}

#[test]
fn the_pin_file_is_sorted_and_newline_terminated() {
    let mut r = StmtRegistry::new();
    r.add(Stmt::new("b", "SMILE_FO", "SELECT 2")).unwrap();
    r.add(Stmt::new("a", "SMILE_FO", "SELECT 1")).unwrap();
    let f = r.pin_file();
    let keys: Vec<&str> = f.lines().map(|l| l.split('\t').next().unwrap()).collect();
    assert_eq!(keys, ["a", "b"]);
    assert!(f.ends_with('\n'));
}

#[test]
fn a_procedure_slot_is_filled_with_a_validated_unbracketed_name() {
    let st = Stmt::new("p", "SMILE_FO", "EXEC {sp} @ID = @ID")
        .dynamic_proc("sp")
        .param(StmtParam::new("ID", StmtParamType::NVarChar));
    st.validate().unwrap();
    let names = |n: &str| BTreeMap::from([("sp".to_owned(), n.to_owned())]);
    assert_eq!(
        st.render(&names("sp_FetchFO")).unwrap(),
        "EXEC sp_FetchFO @ID = @ID"
    );
    assert_eq!(
        st.render(&names("dbo.Site_Fetch")).unwrap(),
        "EXEC dbo.Site_Fetch @ID = @ID"
    );
    for bad in [
        "",
        "dbo.",
        "a.b.c",
        "sp; DROP TABLE x",
        "sp FetchFO",
        "[sp]",
    ] {
        assert!(st.render(&names(bad)).is_err(), "{bad:?}");
    }
    assert!(st.render(&BTreeMap::new()).is_err(), "a slot needs a name");
    // The positional slot is the token `{}`.
    let pos = Stmt::new("q", "SMILE_POS", "EXEC {} @a = @p1")
        .dynamic_proc("")
        .param(StmtParam::new("p1", StmtParamType::NVarChar));
    pos.validate().unwrap();
    let n = BTreeMap::from([(String::new(), "sp_Apply".to_owned())]);
    assert_eq!(pos.render(&n).unwrap(), "EXEC sp_Apply @a = @p1");
    // A declared slot must be in the text, and an undeclared one is a placeholder error.
    assert!(
        Stmt::new("r", "SMILE_FO", "EXEC x")
            .dynamic_proc("sp")
            .validate()
            .is_err()
    );
    assert!(Stmt::new("s", "SMILE_FO", "EXEC {sp}").validate().is_err());
}

fn listed() -> Stmt {
    Stmt::new(
        "mbr.folio.list.byKeys",
        "SMILE_FO",
        "SELECT FolioNum FROM Folio WHERE ExternalConfirmNumber IN ({list}) AND Tag LIKE @Tag",
    )
    .hole("list", Hole::ParamList)
    .param(StmtParam::new("K#", StmtParamType::NVarChar))
    .param(StmtParam::new("Tag", StmtParamType::NVarChar))
}

#[test]
fn a_hole_template_registers_and_has_no_single_text() {
    let mut r = StmtRegistry::new();
    r.add(listed()).unwrap();
    assert!(listed().render(&BTreeMap::new()).is_err());
    let undeclared = Stmt::new("a", "SMILE_FO", "SELECT {x} FROM T");
    assert!(
        undeclared.validate().is_err(),
        "an undeclared {{x}} is refused"
    );
    let touching = Stmt::new("a", "SMILE_FO", "SELECT {a}{b} FROM T")
        .hole("a", Hole::Ident)
        .hole("b", Hole::Ident);
    assert!(touching.validate().unwrap_err().message.contains("touch"));
    let missing = Stmt::new("a", "SMILE_FO", "SELECT 1").hole("a", Hole::Ident);
    assert!(missing.validate().is_err());
}

#[test]
fn a_declared_parameter_the_text_never_reads_fails_with_holes_and_when_open() {
    // RT-2017 R6b review: a declared parameter must be read by the text; holes or an open
    // statement do not excuse it (open accepts undeclared ones, it does not unused declared ones).
    let unused_in_template = listed().param(StmtParam::new("Rvc", StmtParamType::Int));
    let e = unused_in_template.validate().unwrap_err();
    assert!(e.message.contains("Rvc is not used"), "{}", e.message);
    let open = Stmt::new("o", "SMILE_FO", "UPDATE T SET {set} WHERE K = @K")
        .hole("set", Hole::Items(vec!["{c} = {p}".into()]))
        .open_params()
        .param(StmtParam::new("K", StmtParamType::Int))
        .param(StmtParam::new("Unused", StmtParamType::Int));
    assert!(open.validate().unwrap_err().message.contains("Unused"));
    // A parameter one of the hole's choices reads is used.
    let in_choice = Stmt::new("c", "SMILE_FO", "SELECT 1 FROM T WHERE {scope}")
        .hole(
            "scope",
            Hole::Choice(vec!["K = @Ext".into(), "1 = 1".into()]),
        )
        .param(StmtParam::new("Ext", StmtParamType::NVarChar).null());
    in_choice.validate().unwrap();
    let mut r = StmtRegistry::new();
    assert!(
        r.add(listed().param(StmtParam::new("X", StmtParamType::Int)))
            .is_err()
    );
    r.add(listed()).unwrap();
}

#[test]
fn a_db_hole_conforms_only_to_the_database_named_for_it() {
    let s = Stmt::new(
        "d",
        "SMILE_BO",
        "SELECT 1 FROM {bo}.dbo.Store WHERE Rvc IN ({ids})",
    )
    .hole("bo", Hole::Db)
    .hole("ids", Hole::ParamList)
    .param(StmtParam::new("R#", StmtParamType::Int));
    s.validate().unwrap();
    let text = "SELECT 1 FROM [SMILE_BO].dbo.Store WHERE Rvc IN (@R0)";
    let named = |n: &str| BTreeMap::from([("bo".to_owned(), n.to_owned())]);
    s.conforms(text, &named("SMILE_BO")).unwrap();
    assert!(s.conforms(text, &named("OTHER_BO")).is_err());
    assert!(s.conforms(text, &BTreeMap::new()).is_err());
}

#[test]
fn conforms_takes_the_template_with_its_holes_filled_and_nothing_else() {
    let s = listed();
    let names = BTreeMap::new();
    let text = |l: &str| {
        format!("SELECT FolioNum FROM Folio WHERE ExternalConfirmNumber IN ({l}) AND Tag LIKE @Tag")
    };
    s.conforms(&text("@K0"), &names).unwrap();
    s.conforms(&text("@K0,@K1,@K2"), &names).unwrap();
    for bad in [text("1,2"), text("@K0) OR (1=1"), "SELECT 1".to_owned()] {
        assert!(s.conforms(&bad, &names).is_err(), "{bad}");
    }
    let fixed = ok();
    fixed
        .conforms("SELECT RoomNo FROM Room WHERE RoomType = @rt", &names)
        .unwrap();
    assert!(fixed.conforms("SELECT RoomNo FROM Room", &names).is_err());
}

#[test]
fn check_params_matches_names_numbered_families_widths_and_nulls() {
    use dl_tds::Param;
    let s = listed();
    s.check_params(&[
        Param::new("K0", "a"),
        Param::new("K1", "b"),
        Param::new("@Tag", "x"),
    ])
    .unwrap();
    for (why, ps) in [
        (
            "undeclared",
            vec![Param::new("Other", "a"), Param::new("Tag", "x")],
        ),
        (
            "a numbered name needs digits",
            vec![Param::new("K", "a"), Param::new("Tag", "x")],
        ),
        (
            "wrong type",
            vec![Param::new("K0", 1i32), Param::new("Tag", "x")],
        ),
        (
            "varchar is not nvarchar",
            vec![
                Param::new("K0", dl_tds::ParamValue::VarChar(Some("a".into()))),
                Param::new("Tag", "x"),
            ],
        ),
        ("required missing", vec![Param::new("K0", "a")]),
        (
            "null",
            vec![
                Param::new("K0", "a"),
                Param::new("Tag", Option::<String>::None),
            ],
        ),
    ] {
        assert!(s.check_params(&ps).is_err(), "{why}");
    }
    let n = Stmt::new("n", "SMILE_FO", "SELECT @a, @b")
        .param(StmtParam::new("a", StmtParamType::Int))
        .param(StmtParam::new("b", StmtParamType::DateTime).null());
    n.check_params(&[Param::new("a", 1i32)]).unwrap();
    assert!(
        n.check_params(&[Param::new("a", 1i64)]).is_err(),
        "int is not bigint"
    );
    n.check_params(&[
        Param::new("a", 1i32),
        Param::new("b", Option::<dl_time::DateTime>::None),
    ])
    .unwrap();
}

#[test]
fn an_open_statement_accepts_the_parameters_its_text_composes() {
    use dl_tds::Param;
    let s = Stmt::new(
        "w",
        "SMILE_FO",
        "UPDATE Folio SET {set} WHERE FolioNum = @FolioNum",
    )
    .hole("set", Hole::SetList)
    .open_params()
    .param(StmtParam::new("FolioNum", StmtParamType::Decimal));
    let d = dl_tds::ParamValue::Decimal(Some(1i64.into()));
    s.check_params(&[
        Param::new("@TelNumM", "0"),
        Param::new("@FolioNum", d.clone()),
    ])
    .unwrap();
    assert!(s.check_params(&[Param::new("@TelNumM", "0")]).is_err());
    assert!(
        s.check_params(&[Param::new("bad name", "0"), Param::new("FolioNum", d)])
            .is_err()
    );
}

#[test]
fn a_procedure_call_is_its_name() {
    let s = Stmt::new("p", "SMILE_FO", "GetFolioNumber").proc_call();
    s.validate().unwrap();
    let names = BTreeMap::new();
    s.conforms("GetFolioNumber", &names).unwrap();
    assert!(s.conforms("GetConfirmNum", &names).is_err());
    assert!(
        Stmt::new("p", "SMILE_FO", "Get Folio")
            .proc_call()
            .validate()
            .is_err()
    );
}
