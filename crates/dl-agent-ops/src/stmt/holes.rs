//! Typed holes of a statement template (RT-2055 R3).
//!
//! Some module statements are not one text: an `IN (@K0,@K1,...)` list has the length of its input, an
//! install-dependent column list has the columns the install has, an `UPDATE ... SET` has the fields
//! that changed. The registry pins the *template* (the text with `{name}` tokens) and each token
//! declares what may stand there ([`Hole`]). The executor accepts a runtime text only when it is
//! the template with every hole filled by something its kind allows; nothing else of the text may differ.
//! Values never go into a hole: they are parameters.

use std::collections::BTreeMap;

/// What may stand where a template has a `{name}` token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hole {
    /// Exactly one of these texts (the variants of a builder, a fixed clause or none).
    Choice(Vec<String>),
    /// Numbered parameters: `@K0,@K1`, `@K1, @K2` or the same in parentheses.
    ParamList,
    /// One column: `Col`, `alias.Col` or `[Col]`.
    Ident,
    /// Columns separated by `, `.
    IdentList,
    /// The values of an `INSERT`: `@param`, a literal of [`VALUE_LITERALS`] or one of these
    /// module literals (a subquery the module pins), separated by `, ` outside parentheses.
    ValueList(Vec<String>),
    /// The items of an `UPDATE ... SET`: each one of the five forms of the module's column list.
    SetList,
    /// The changed columns of a positional `UPDATE ... SET` (RT-2055 R4): `, Col = @p2, Col2 = @p3`,
    /// each column one of the listed ones, the parameters numbered, or nothing.
    PosSet(Vec<String>),
    /// A bounded SQL fragment, or nothing (a column expression or a predicate): letters, digits and
    /// `_ . , ( ) @ ' = < > + - * / % [ ]`, white space; no `;`, comment or unbalanced quote or parenthesis.
    Expr,
    /// A database name the module brackets into a template that also has other holes (RT-2017
    /// R6b; a dynamic database placeholder does not go with holes): `[name]`, the name
    /// `^[A-Za-z0-9_]+$` as [`super::valid_db_name`] checks it. A template matches only when
    /// the name is the one the module chose for this hole (the `names` entry of the hole's own
    /// name, as for a dynamic database placeholder): no entry, or another name, is refused.
    Db,
    /// Items separated by `, ` outside parentheses (RT-2017 R6b), each one of these patterns,
    /// where `{c}` stands for one bracketed column `[Col]` and `{p}` for a numbered parameter
    /// `@p0`: the column lists, values and `SET` items a module builds from a live table.
    /// RT-2017 R6c adds `{q}`, a numbered parameter of any letter family (`@C0`, `@Q12`),
    /// `{n}`, a row number (digits), and `{a}`, a procedure argument name (`@Name`): the
    /// `VALUES` rows and the vendor procedure arguments a module builds from its input.
    Items(Vec<String>),
}

/// The literals an `INSERT` / `UPDATE` item may carry besides a parameter.
pub const VALUE_LITERALS: [&str; 4] = ["GETDATE()", "0", "1", "''"];

impl Hole {
    /// The kind as the registry JSON spells it.
    pub fn kind(&self) -> &'static str {
        match self {
            Hole::Choice(_) => "choice",
            Hole::ParamList => "param_list",
            Hole::Ident => "ident",
            Hole::IdentList => "ident_list",
            Hole::ValueList(_) => "value_list",
            Hole::SetList => "set_list",
            Hole::PosSet(_) => "pos_set",
            Hole::Expr => "expr",
            Hole::Db => "db",
            Hole::Items(_) => "items",
        }
    }

    /// Whether `text` may stand in this hole.
    pub fn accepts(&self, text: &str) -> bool {
        match self {
            Hole::Choice(list) => list.iter().any(|c| c == text),
            Hole::ParamList => param_list(text),
            Hole::Ident => ident(text),
            Hole::IdentList => split_commas(text).is_some_and(|v| v.iter().all(|c| ident(c))),
            Hole::ValueList(extra) => split_top(text).is_some_and(|v| {
                v.iter()
                    .all(|x| value_item(x) || extra.iter().any(|e| e == x))
            }),
            Hole::SetList => split_top(text).is_some_and(|v| v.iter().all(|x| set_item(x))),
            Hole::PosSet(cols) => pos_set(text, cols),
            Hole::Expr => text.is_empty() || expr(text),
            Hole::Db => text
                .strip_prefix('[')
                .and_then(|t| t.strip_suffix(']'))
                .is_some_and(super::valid_db_name),
            Hole::Items(patterns) => split_top(text)
                .is_some_and(|v| v.iter().all(|x| patterns.iter().any(|p| item_is(p, x)))),
        }
    }
}

fn word(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && !b[0].is_ascii_digit()
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

fn ident(s: &str) -> bool {
    let core = match s.split_once('.') {
        Some((a, b)) => {
            if !word(a) {
                return false;
            }
            b
        }
        None => s,
    };
    let core = core
        .strip_prefix('[')
        .and_then(|c| c.strip_suffix(']'))
        .unwrap_or(core);
    word(core)
}

fn split_commas(s: &str) -> Option<Vec<&str>> {
    if s.is_empty() {
        return None;
    }
    let v: Vec<&str> = s.split(", ").collect();
    v.iter().all(|x| !x.is_empty()).then_some(v)
}

fn param_list(s: &str) -> bool {
    let s = s
        .strip_prefix('(')
        .and_then(|x| x.strip_suffix(')'))
        .unwrap_or(s);
    if s.is_empty() {
        return false;
    }
    s.split(',').all(|item| {
        let item = item.strip_prefix(' ').unwrap_or(item);
        let Some(name) = item.strip_prefix('@') else {
            return false;
        };
        let digits = name.bytes().rev().take_while(u8::is_ascii_digit).count();
        digits > 0 && digits < name.len() && word(name) && name.as_bytes()[0].is_ascii_alphabetic()
    })
}

fn value_item(s: &str) -> bool {
    VALUE_LITERALS.contains(&s) || s.strip_prefix('@').is_some_and(word)
}

/// Splits at `, ` outside parentheses and quotes.
fn split_top(s: &str) -> Option<Vec<&str>> {
    if s.is_empty() {
        return None;
    }
    let b = s.as_bytes();
    let (mut depth, mut quote, mut start) = (0i32, false, 0usize);
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\'' => quote = !quote,
            b'(' if !quote => depth += 1,
            b')' if !quote => depth -= 1,
            b',' if !quote && depth == 0 && b.get(i + 1) == Some(&b' ') => {
                out.push(&s[start..i]);
                start = i + 2;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    (depth == 0 && !quote && out.iter().all(|x| !x.is_empty())).then_some(out)
}

/// One item of a column list's `SET`: `c = @c`, `c = COALESCE(@c, c)`,
/// `c = COALESCE(c, @c)`, the fill-blank `CASE` or `c = <literal>`.
fn set_item(item: &str) -> bool {
    let Some((c, rest)) = item.split_once(" = ") else {
        return false;
    };
    if !word(c) {
        return false;
    }
    let forms = [
        format!("@{c}"),
        format!("COALESCE(@{c}, {c})"),
        format!("COALESCE({c}, @{c})"),
        format!("CASE WHEN LTRIM(RTRIM(ISNULL({c}, ''))) = '' THEN @{c} ELSE {c} END"),
    ];
    forms.iter().any(|f| f == rest) || VALUE_LITERALS.contains(&rest)
}

/// `, Col = @p2, Col2 = @p3`: items of `, <listed column> = @p<digits>`, or nothing.
fn pos_set(s: &str, cols: &[String]) -> bool {
    let mut rest = s;
    while !rest.is_empty() {
        let Some(item) = rest.strip_prefix(", ") else {
            return false;
        };
        let end = item.find(", ").unwrap_or(item.len());
        let (one, tail) = item.split_at(end);
        let Some((col, p)) = one.split_once(" = @p") else {
            return false;
        };
        if !cols.iter().any(|c| c == col) || p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())
        {
            return false;
        }
        rest = tail;
    }
    true
}

/// Whether `s` is `pattern` with each `{c}` a bracketed column, each `{p}` a numbered
/// `@p` parameter, each `{q}` a numbered parameter of any letter family, each `{n}` digits
/// and each `{a}` one `@name`; every other character literal.
fn item_is(pattern: &str, s: &str) -> bool {
    let (mut p, mut r) = (pattern, s);
    loop {
        if p.is_empty() {
            return r.is_empty();
        }
        if let Some(rest) = p.strip_prefix("{n}") {
            let n = r.bytes().take_while(u8::is_ascii_digit).count();
            if n == 0 {
                return false;
            }
            (p, r) = (rest, &r[n..]);
            continue;
        }
        if let Some(rest) = p.strip_prefix("{q}") {
            let Some(after) = r.strip_prefix('@') else {
                return false;
            };
            let letters = after.bytes().take_while(u8::is_ascii_alphabetic).count();
            let digits = after[letters..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
            if letters == 0 || digits == 0 {
                return false;
            }
            (p, r) = (rest, &after[letters + digits..]);
            continue;
        }
        if let Some(rest) = p.strip_prefix("{a}") {
            let Some(after) = r.strip_prefix('@') else {
                return false;
            };
            let n = after
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            if !word(&after[..n]) {
                return false;
            }
            (p, r) = (rest, &after[n..]);
            continue;
        }
        if let Some(rest) = p.strip_prefix("{c}") {
            let Some(after) = r.strip_prefix('[') else {
                return false;
            };
            let Some(end) = after.find(']') else {
                return false;
            };
            if !word(&after[..end]) {
                return false;
            }
            (p, r) = (rest, &after[end + 1..]);
            continue;
        }
        if let Some(rest) = p.strip_prefix("{p}") {
            let Some(after) = r.strip_prefix("@p") else {
                return false;
            };
            let n = after.bytes().take_while(u8::is_ascii_digit).count();
            if n == 0 {
                return false;
            }
            (p, r) = (rest, &after[n..]);
            continue;
        }
        let ch = p.chars().next().unwrap_or(' ');
        let Some(rest) = r.strip_prefix(ch) else {
            return false;
        };
        (p, r) = (&p[ch.len_utf8()..], rest);
    }
}

fn expr(s: &str) -> bool {
    if s.is_empty() || s.contains("--") || s.contains("/*") || s.contains("*/") {
        return false;
    }
    let ok = |c: char| {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '_' | '.'
                    | ','
                    | '('
                    | ')'
                    | '@'
                    | '\''
                    | '='
                    | '<'
                    | '>'
                    | '+'
                    | '-'
                    | '*'
                    | '/'
                    | '%'
                    | '['
                    | ']'
                    | ' '
                    | '\n'
                    | '\r'
                    | '\t'
            )
    };
    if !s.chars().all(ok) {
        return false;
    }
    let (mut depth, mut quotes) = (0i32, 0usize);
    for c in s.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '\'' => quotes += 1,
            _ => {}
        }
        if depth < 0 {
            return false;
        }
    }
    depth == 0 && quotes % 2 == 0
}

/// The literal pieces of a template and the order of its holes: `n + 1` pieces around `n` holes.
pub(crate) fn split_template(text: &str, holes: &[(String, Hole)]) -> (Vec<String>, Vec<usize>) {
    let mut pieces = vec![String::new()];
    let mut order = Vec::new();
    let mut i = 0;
    let b = text.as_bytes();
    while i < b.len() {
        if b[i] == b'{'
            && let Some(end) = text[i + 1..].find('}')
        {
            let name = &text[i + 1..i + 1 + end];
            if let Some(k) = holes.iter().position(|(n, _)| n == name) {
                order.push(k);
                pieces.push(String::new());
                i += end + 2;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        pieces.last_mut().expect("a piece").push(ch);
        i += ch.len_utf8();
    }
    (pieces, order)
}

/// Whether `runtime` is the template with every hole filled by what its kind accepts.
///
/// # Errors
/// What differs.
pub(crate) fn match_template(
    template: &str,
    holes: &[(String, Hole)],
    runtime: &str,
    names: &BTreeMap<String, String>,
) -> Result<(), String> {
    if let Some((name, _)) = holes
        .iter()
        .find(|(n, h)| *h == Hole::Db && !names.contains_key(n))
    {
        return Err(format!("no database name chosen for {{{name}}}"));
    }
    let (pieces, order) = split_template(template, holes);
    let rest = runtime
        .strip_prefix(pieces[0].as_str())
        .ok_or("the text does not start as the registered statement")?;
    if fill(&pieces, &order, holes, names, 0, rest) {
        Ok(())
    } else {
        Err("the text is not the registered statement with its holes filled".into())
    }
}

/// Whether `cap` may fill hole `name`: what its kind allows and, for a database hole, the
/// bracketed name the module chose for it.
fn takes(name: &str, hole: &Hole, cap: &str, names: &BTreeMap<String, String>) -> bool {
    hole.accepts(cap)
        && (*hole != Hole::Db
            || names
                .get(name)
                .is_some_and(|n| cap.len() == n.len() + 2 && &cap[1..cap.len() - 1] == n))
}

fn fill(
    pieces: &[String],
    order: &[usize],
    holes: &[(String, Hole)],
    names: &BTreeMap<String, String>,
    k: usize,
    rest: &str,
) -> bool {
    if k == order.len() {
        return rest.is_empty();
    }
    let (name, hole) = &holes[order[k]];
    let next = pieces[k + 1].as_str();
    if k + 1 == order.len() {
        return rest
            .strip_suffix(next)
            .is_some_and(|cap| takes(name, hole, cap, names));
    }
    let mut from = 0;
    while let Some(at) = rest[from..].find(next) {
        let at = from + at;
        if takes(name, hole, &rest[..at], names)
            && fill(pieces, order, holes, names, k + 1, &rest[at + next.len()..])
        {
            return true;
        }
        from = at + rest[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    fn holes(list: &[(&str, Hole)]) -> Vec<(String, Hole)> {
        list.iter()
            .map(|(n, h)| ((*n).to_owned(), h.clone()))
            .collect()
    }

    #[test]
    fn a_param_list_is_numbered_parameters_only() {
        let h = Hole::ParamList;
        for ok in ["@K0", "@K0,@K1", "(@Nums1,@Nums2)", "@Ex0, @Ex1"] {
            assert!(h.accepts(ok), "{ok}");
        }
        for bad in ["", "@K", "K0", "@K0;DROP", "@K0,1", "(@K0", "@K0) OR (1=1"] {
            assert!(!h.accepts(bad), "{bad}");
        }
    }

    #[test]
    fn columns_and_values_are_identifiers_and_parameters() {
        assert!(Hole::Ident.accepts("a.Col") && Hole::Ident.accepts("[MobileNum]"));
        assert!(!Hole::Ident.accepts("a.Col; --") && !Hole::Ident.accepts("1x"));
        assert!(Hole::IdentList.accepts("FolioNum, TelNumM"));
        assert!(!Hole::IdentList.accepts("FolioNum,TelNumM") && !Hole::IdentList.accepts(""));
        assert!(Hole::ValueList(vec![]).accepts("@FolioNum, GETDATE(), @TelNumM, 0"));
        assert!(!Hole::ValueList(vec![]).accepts("@a, (SELECT 1)"));
        let sub = "(SELECT MAX(n) + 1 FROM T WITH (UPDLOCK, HOLDLOCK) WHERE k = @K)".to_owned();
        let with = Hole::ValueList(vec![sub.clone()]);
        assert!(with.accepts(&format!("@FolioNum, {sub}, @Qty")));
        assert!(!with.accepts("@a, (SELECT MAX(n) FROM U)"));
    }

    #[test]
    fn a_set_list_has_only_the_five_forms_of_the_column_list() {
        let ok = "A = @A, B = COALESCE(@B, B), C = COALESCE(C, @C), \
                  D = CASE WHEN LTRIM(RTRIM(ISNULL(D, ''))) = '' THEN @D ELSE D END, E = GETDATE()";
        assert!(Hole::SetList.accepts(ok));
        for bad in [
            "A = @B",
            "A = 2",
            "A = @A, B",
            "A = @A OR 1 = 1",
            "A = (SELECT 1)",
        ] {
            assert!(!Hole::SetList.accepts(bad), "{bad}");
        }
    }

    #[test]
    fn a_pos_set_is_listed_columns_with_numbered_parameters() {
        let h = Hole::PosSet(vec!["ArrivalDate".into(), "LastName".into()]);
        for ok in [
            "",
            ", ArrivalDate = @p2",
            ", ArrivalDate = @p2, LastName = @p3",
        ] {
            assert!(h.accepts(ok), "{ok}");
        }
        for bad in [
            "ArrivalDate = @p2",
            ", CancelNum = @p2",
            ", ArrivalDate = 1",
            ", ArrivalDate = @p",
            ", ArrivalDate = @p2 OR 1 = 1",
            ", ArrivalDate = @p2,LastName = @p3",
        ] {
            assert!(!h.accepts(bad), "{bad}");
        }
    }

    #[test]
    fn an_expr_is_a_bounded_fragment() {
        let h = Hole::Expr;
        assert!(h.accepts("CAST(ISNULL(s.Qty, 0) AS int)"));
        assert!(h.accepts("(t.A IN (@E0,@E1) OR (t.B = @C0 AND (SELECT K FROM x(t.S)) = @S0))"));
        for bad in [
            "1; DROP TABLE x",
            "a -- c",
            "a /* c */",
            "(a",
            "a)",
            "'a",
            "a\u{0}",
        ] {
            assert!(!h.accepts(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_template_matches_only_with_its_holes_filled_by_their_kind() {
        let hs = holes(&[("list", Hole::ParamList), ("col", Hole::Ident)]);
        let t = "SELECT {col} FROM T WHERE K IN ({list}) AND X = @X";
        assert!(
            match_template(
                t,
                &hs,
                "SELECT [Phone] FROM T WHERE K IN (@K0,@K1,@K2) AND X = @X",
                &none()
            )
            .is_ok()
        );
        assert!(
            match_template(
                t,
                &hs,
                "SELECT a.b FROM T WHERE K IN (@K0) AND X = @X",
                &none()
            )
            .is_ok()
        );
        for bad in [
            "SELECT [Phone] FROM T WHERE K IN (1,2) AND X = @X",
            "SELECT [Phone] FROM T WHERE K IN (@K0) AND X = @X OR 1=1",
            "SELECT [Phone] FROM U WHERE K IN (@K0) AND X = @X",
            "SELECT 1,2 FROM T WHERE K IN (@K0) AND X = @X",
        ] {
            assert!(match_template(t, &hs, bad, &none()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_db_hole_is_one_bracketed_plain_name() {
        for ok in ["[SMILE_FO]", "[CT_Demo_FO]", "[1db]"] {
            assert!(Hole::Db.accepts(ok), "{ok}");
        }
        for bad in ["SMILE_FO", "[srv].[db]", "[a b]", "[]", "[x;DROP]", "[a]]"] {
            assert!(!Hole::Db.accepts(bad), "{bad}");
        }
        let hs = holes(&[("fo", Hole::Db), ("ids", Hole::ParamList)]);
        let t = "UPDATE {fo}.dbo.T SET x = 1 WHERE id IN ({ids}); SELECT 1 FROM {fo}.dbo.T;";
        let fo1 = BTreeMap::from([("fo".to_owned(), "FO1".to_owned())]);
        assert!(
            match_template(
                t,
                &hs,
                "UPDATE [FO1].dbo.T SET x = 1 WHERE id IN (@Id0, @Id1); SELECT 1 FROM [FO1].dbo.T;",
                &fo1
            )
            .is_ok()
        );
        assert!(
            match_template(
                t,
                &hs,
                "UPDATE [srv].[FO1].dbo.T SET x = 1 WHERE id IN (@Id0); SELECT 1 FROM [FO1].dbo.T;",
                &fo1
            )
            .is_err()
        );
    }

    #[test]
    fn a_db_hole_takes_only_the_database_the_module_chose() {
        let hs = holes(&[("fo", Hole::Db), ("ids", Hole::ParamList)]);
        let t = "UPDATE {fo}.dbo.T SET x = 1 WHERE id IN ({ids}); SELECT 1 FROM {fo}.dbo.T;";
        let text = "UPDATE [FO1].dbo.T SET x = 1 WHERE id IN (@Id0); SELECT 1 FROM [FO1].dbo.T;";
        let chosen = |n: &str| BTreeMap::from([("fo".to_owned(), n.to_owned())]);
        assert!(match_template(t, &hs, text, &chosen("FO1")).is_ok());
        // Another valid name than the chosen one, a prefix of it, or no choice at all.
        for names in [chosen("FO2"), chosen("FO"), chosen("FO1x"), none()] {
            assert!(match_template(t, &hs, text, &names).is_err(), "{names:?}");
        }
        // Each place of the hole is checked: the second one names another database.
        let mixed = "UPDATE [FO1].dbo.T SET x = 1 WHERE id IN (@Id0); SELECT 1 FROM [FO2].dbo.T;";
        assert!(match_template(t, &hs, mixed, &chosen("FO1")).is_err());
    }

    #[test]
    fn items_are_the_listed_patterns_of_columns_and_numbered_parameters() {
        let vals = Hole::Items(vec!["{p}".into(), "dbo.Unicode2TCVN({p})".into()]);
        assert!(vals.accepts("@p0, dbo.Unicode2TCVN(@p1), @p12"));
        for bad in [
            "",
            "@p",
            "@x0",
            "@p0,@p1",
            "dbo.F(@p0)",
            "@p0, 1",
            "(SELECT 1)",
        ] {
            assert!(!vals.accepts(bad), "{bad}");
        }
        let set = Hole::Items(vec![
            "{c} = {p}".into(),
            "{c} = dbo.Unicode2TCVN({p})".into(),
        ]);
        assert!(set.accepts("[CashIn] = @p0, [ShiftNotes] = dbo.Unicode2TCVN(@p1)"));
        assert!(!set.accepts("[CashIn] = @p0 OR 1 = 1"));
        assert!(!set.accepts("CashIn = @p0"));
        let list = Hole::Items(vec![
            "{c}".into(),
            "CONVERT(varbinary(max), {c}) AS {c}".into(),
        ]);
        assert!(list.accepts("[A], CONVERT(varbinary(max), [B]) AS [B]"));
        assert!(!list.accepts("[A], (SELECT 1) AS [B]"));
        assert!(!list.accepts("[A]]"));
    }

    #[test]
    fn items_take_numbered_rows_parameters_and_argument_names() {
        // RT-2017 R6c: the VALUES rows and the vendor procedure arguments of a module.
        let rows = Hole::Items(vec!["({n}, {q}, {q})".into()]);
        assert!(rows.accepts("(0, @C0, @Q0), (1, @C1, @Q1)"));
        for bad in [
            "(0, @C0)",
            "(x, @C0, @Q0)",
            "(0, @C, @Q0)",
            "(0, @0, @Q0)",
            "(0, @C0, @Q0) OR 1 = 1",
            "(0, @C0, (SELECT 1))",
        ] {
            assert!(!rows.accepts(bad), "{bad}");
        }
        let wrapped = Hole::Items(vec!["({q})".into()]);
        assert!(wrapped.accepts("(@I0), (@I1)"));
        assert!(!wrapped.accepts("(@I0), (@VSeq)"));
        let args = Hole::Items(vec![
            "{a} = @VSeq".into(),
            "{a} = 0".into(),
            "{a} = @User".into(),
        ]);
        assert!(args.accepts("@vSeq = @VSeq, @IsSale = 0, @UserName = @User"));
        for bad in [
            "@a = @Other",
            "@a = 1",
            "a = @VSeq",
            "@ = @VSeq",
            "@a b = 0",
        ] {
            assert!(!args.accepts(bad), "{bad}");
        }
    }

    #[test]
    fn choice_holes_allow_the_empty_text() {
        let hs = holes(&[(
            "cancel",
            Hole::Choice(vec![String::new(), "AND x = 0".into()]),
        )]);
        let t = "SELECT 1 WHERE a = 1 {cancel}";
        assert!(match_template(t, &hs, "SELECT 1 WHERE a = 1 ", &none()).is_ok());
        assert!(match_template(t, &hs, "SELECT 1 WHERE a = 1 AND x = 0", &none()).is_ok());
        assert!(match_template(t, &hs, "SELECT 1 WHERE a = 1 AND x = 1", &none()).is_err());
    }
}
