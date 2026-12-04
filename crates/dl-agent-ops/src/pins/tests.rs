use super::*;

fn lits(src: &str) -> Vec<String> {
    scan_rust(src, "x.rs").into_iter().map(|f| f.text).collect()
}

#[test]
fn plain_raw_and_continued_literals_are_evaluated_like_the_compiler() {
    let src = r####"
const A: &str = "SELECT a,\n  b FROM T WHERE x = 'y'";
const B: &str = r#"SELECT "q" FROM T"#;
const C: &str = "SELECT a \
                 FROM T";
fn f() { let _ = "not sql at all"; let _ = b"SELECT bytes FROM T"; }
"####;
    assert_eq!(
        lits(src),
        [
            "SELECT a,\n  b FROM T WHERE x = 'y'",
            "SELECT \"q\" FROM T",
            "SELECT a FROM T"
        ]
    );
}

#[test]
fn const_names_and_lines_are_recorded() {
    let f = scan_rust("\n\nconst Q_ONE: &str = \"SELECT 1 FROM T\";\n", "a/b.rs");
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].id, "a/b.rs:3 Q_ONE");
    assert_eq!(f[0].kind, "lit");
}

#[test]
fn concat_of_literals_is_one_text() {
    let src = r#"const Q: &str = concat!("SELECT a ", "FROM T ", "WHERE b = @b");"#;
    assert_eq!(lits(src), ["SELECT a FROM T WHERE b = @b"]);
}

#[test]
fn comments_chars_and_lifetimes_do_not_confuse_the_scanner() {
    let src = r#"
// "SELECT in a comment FROM T"
/* "SELECT in a block FROM T" /* nested */ still */
fn g<'a>(x: &'a str) -> char { let _q = '"'; let _e = '\''; 'z' }
const Q: &str = "SELECT after FROM T";
"#;
    assert_eq!(lits(src), ["SELECT after FROM T"]);
}

#[test]
fn a_unit_test_module_is_cut_but_a_declaration_is_not() {
    let src = "const A: &str = \"SELECT 1 FROM T\";\n#[cfg(test)]\nmod tests {\n const B: &str = \"SELECT 2 FROM T\";\n}\n";
    assert_eq!(lits(src), ["SELECT 1 FROM T"]);
    let decl = "#[cfg(test)]\nmod tests;\nconst A: &str = \"SELECT 1 FROM T\";\n";
    assert_eq!(lits(decl), ["SELECT 1 FROM T"]);
}

#[test]
fn the_classifier_keeps_sql_and_drops_prose() {
    for yes in [
        "SELECT a FROM T",
        "EXEC srCI_x @a = @a",
        "IF OBJECT_ID('x') IS NOT NULL DROP TABLE x",
        "SET LOCK_TIMEOUT 1000",
        "  UPDATE T SET a = 1",
        "x FROM dbo.T WHERE y",
        "select a from t",
    ] {
        assert!(looks_like_sql(yes), "{yes}");
    }
    for no in [
        "connecting to the cloud",
        "Update available",
        "SET",
        "failed",
        "if x then y",
        "use of closed channel",
        "CREATE booking written",
        "backfill state unreadable; starting from the beginning of the range",
        "derived from the SMILE configuration",
        "restore {} from {}: {e}",
    ] {
        assert!(!looks_like_sql(no), "{no}");
    }
}

#[test]
fn bundles_split_into_procedures_and_keep_every_byte() {
    let bundle = "-- head\nCREATE PROCEDURE dbo.a\nAS SELECT 1\nGO\n\nCREATE PROCEDURE [dbo].b @x int\nAS SELECT 2\n";
    let p = split_procedures(bundle, "p:");
    assert_eq!(p.len(), 2);
    assert_eq!(p[0].id, "p:dbo.a");
    assert_eq!(p[1].id, "p:[dbo].b");
    let joined: String = p.iter().map(|f| f.text.as_str()).collect();
    assert!(
        bundle.ends_with(&joined),
        "blocks tile the bundle after the head"
    );
}

#[test]
fn the_pin_file_round_trips_and_detects_changes_moves_and_additions() {
    let a = Found {
        kind: "lit",
        id: "a.rs:1 A".into(),
        text: "SELECT 1 FROM T".into(),
    };
    let b = Found {
        kind: "lit",
        id: "a.rs:2 B".into(),
        text: "SELECT 2 FROM T".into(),
    };
    let file = render(&[a.clone(), b.clone()]);
    let pins = parse(&file);
    assert_eq!(pins.len(), 2);
    assert!(diff(&pins, &[a.clone(), b.clone()]).is_empty());
    // Moved to another file and line: the pin holds.
    let moved = Found {
        id: "z.rs:90 A".into(),
        ..a.clone()
    };
    assert!(diff(&pins, &[moved, b.clone()]).is_empty());
    // One byte changed: the old pin is missing and the new text is new.
    let edited = Found {
        text: "SELECT 1 FROM T ".into(),
        ..a.clone()
    };
    let d = diff(&pins, &[edited, b.clone()]);
    assert_eq!(d.len(), 2, "{d:?}");
    // A new statement and a deleted one both fail.
    assert_eq!(diff(&pins, &[a.clone(), b.clone(), b.clone()]).len(), 1);
    assert_eq!(diff(&pins, &[a]).len(), 1);
    // Line endings are not part of the text.
    let crlf = Found {
        text: "SELECT 2\r\nFROM T".into(),
        ..b.clone()
    };
    let lf = Found {
        text: "SELECT 2\nFROM T".into(),
        ..b
    };
    assert_eq!(render(&[crlf]), render(&[lf]));
}
