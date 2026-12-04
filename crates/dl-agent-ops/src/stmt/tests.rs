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
