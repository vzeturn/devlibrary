//! Static checks of the replay scenario files (no SQL Server needed).

use super::parse;

#[test]
fn scenario_files_are_cited_statements() {
    for (n, text) in [
        ("note", include_str!("../../scenarios/note.yaml")),
        ("cash", include_str!("../../scenarios/cash.yaml")),
        ("discount", include_str!("../../scenarios/discount.yaml")),
        ("card", include_str!("../../scenarios/card.yaml")),
        ("qr", include_str!("../../scenarios/qr.yaml")),
        ("reopen", include_str!("../../scenarios/reopen.yaml")),
        ("split", include_str!("../../scenarios/split.yaml")),
        ("void", include_str!("../../scenarios/void.yaml")),
        ("voidline", include_str!("../../scenarios/voidline.yaml")),
        ("voidsent", include_str!("../../scenarios/voidsent.yaml")),
        (
            "tenderremove",
            include_str!("../../scenarios/tenderremove.yaml"),
        ),
        (
            "cancelempty",
            include_str!("../../scenarios/cancelempty.yaml"),
        ),
    ] {
        let sc = parse(text);
        assert!(sc.steps.len() > 5, "{n}");
        assert!(sc.steps.iter().any(|s| s.phase.is_some()), "{n}");
        assert!(
            sc.steps
                .iter()
                .all(|s| s.cite.chars().any(|c| c.is_ascii_digit())),
            "{n}: every step cites a line"
        );
    }
}

/// Top-level comma count of a parenthesised list (quotes and nested parentheses kept whole).
fn list_len(s: &str) -> usize {
    let (mut depth, mut quoted, mut n) = (0i32, false, 1usize);
    for ch in s.chars() {
        match ch {
            '\'' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => n += 1,
            _ => {}
        }
    }
    n
}

/// Every `Insert Into T(cols) Values(vals)` gives one value per column (RT-2195: the
/// CreateNewCheck 163060 tmpInvoice insert lost StsCode8, 41 columns against 40 values).
#[test]
fn scenario_inserts_have_one_value_per_column() {
    for (n, text) in [
        ("baseline", include_str!("../../scenarios/baseline.yaml")),
        ("note", include_str!("../../scenarios/note.yaml")),
        ("cash", include_str!("../../scenarios/cash.yaml")),
        ("discount", include_str!("../../scenarios/discount.yaml")),
        ("card", include_str!("../../scenarios/card.yaml")),
        ("qr", include_str!("../../scenarios/qr.yaml")),
        ("reopen", include_str!("../../scenarios/reopen.yaml")),
        ("split", include_str!("../../scenarios/split.yaml")),
        ("void", include_str!("../../scenarios/void.yaml")),
        ("voidline", include_str!("../../scenarios/voidline.yaml")),
        ("voidsent", include_str!("../../scenarios/voidsent.yaml")),
        (
            "tenderremove",
            include_str!("../../scenarios/tenderremove.yaml"),
        ),
        (
            "cancelempty",
            include_str!("../../scenarios/cancelempty.yaml"),
        ),
    ] {
        for s in parse(text).steps {
            let sql = s.sql.trim();
            let lower = sql.to_ascii_lowercase();
            let (Some(open), Some(vals)) = (lower.find('('), lower.find(") values(")) else {
                continue;
            };
            if !lower.starts_with("insert into") || !sql.ends_with(')') {
                continue;
            }
            let cols = &sql[open + 1..vals];
            let values = &sql[vals + ") values(".len()..sql.len() - 1];
            assert_eq!(
                list_len(cols),
                list_len(values),
                "{n}: {}: columns vs values\n{sql}",
                s.cite
            );
        }
    }
}
