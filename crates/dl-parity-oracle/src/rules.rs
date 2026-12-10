//! `oracle-ignore.toml`: what a diff leaves out or normalises. Every rule needs a non-empty
//! `reason`; a rule without one (or any unknown section or key) is an error, exit code 2.
//!
//! ```toml
//! [[ignore_table]]   # whole tables
//! match = "Pda_*"
//! reason = "agent-only journal tables"
//!
//! [[ignore_column]]  # "Column" or "Table.Column" globs (* and ?, case-insensitive)
//! match = ["*.OpenTime", "*.WSID"]
//! reason = "wall clock and machine name"
//!
//! [[remap]]          # identity values -> #1, #2.. by order of appearance, per column name
//! match = ["CheckNo", "TrnSeq"]
//! reason = "the two branches number checks from different counters"
//!
//! [[round]]          # numbers rounded half away from zero to log10(decdiv) places
//! match = "*.SubTotal"
//! decdiv = 100
//! reason = "GlobPara DecDiv"
//!
//! [[trim]]           # trailing spaces of text cut (TCVN3 char padding)
//! match = "*"
//! reason = "char(n) padding"
//! ```

use std::path::Path;

use crate::error::Error;
use crate::toml::{Entry, Item, parse};

/// One rule: its patterns and the reason it exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// Section name (`ignore_table`, `ignore_column`, `remap`, `round`, `trim`).
    pub kind: String,
    /// Globs.
    pub patterns: Vec<String>,
    /// Why the rule exists (never empty).
    pub reason: String,
    /// `round` only: decimal places (`log10(decdiv)`).
    pub decimals: u32,
}

impl Rule {
    /// A rule of `kind` (decimals 0).
    pub fn new(kind: &str, patterns: &[&str], reason: &str) -> Rule {
        Rule {
            kind: kind.to_owned(),
            patterns: patterns.iter().map(|p| (*p).to_owned()).collect(),
            reason: reason.to_owned(),
            decimals: 0,
        }
    }

    /// True when a pattern names the table `table` (`schema.table` or bare name).
    pub fn matches_table(&self, table: &str) -> bool {
        self.patterns.iter().any(|p| table_matches(p, table))
    }

    /// True when a pattern names `column` of `table`.
    pub fn matches_column(&self, table: &str, column: &str) -> bool {
        self.patterns.iter().any(|p| match p.rsplit_once('.') {
            Some((t, c)) => table_matches(t, table) && glob(c, column),
            None => glob(p, column),
        })
    }
}

fn table_matches(pattern: &str, table: &str) -> bool {
    glob(pattern, table) || glob(pattern, crate::model::bare(table))
}

/// The rules of a diff.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Rules {
    /// Every rule, in file order.
    pub rules: Vec<Rule>,
}

const KINDS: [&str; 5] = ["ignore_table", "ignore_column", "remap", "round", "trim"];

impl Rules {
    /// Reads and checks a rules file.
    pub fn load(path: &Path) -> Result<Rules, Error> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::new(format!("rules {}: {e}", path.display())))?;
        Rules::parse(&text)
    }

    /// Parses and checks rules text.
    pub fn parse(text: &str) -> Result<Rules, Error> {
        let rules = parse(text)?
            .into_iter()
            .map(rule)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Rules { rules })
    }

    /// The rules of `kind`.
    pub fn of<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a Rule> + 'a {
        self.rules.iter().filter(move |r| r.kind == kind)
    }
}

fn rule(e: Entry) -> Result<Rule, Error> {
    let at = |m: &str| Error::new(format!("rules line {} [[{}]]: {m}", e.line, e.name));
    if !KINDS.contains(&e.name.as_str()) {
        return Err(at(
            "unknown section (ignore_table, ignore_column, remap, round, trim)",
        ));
    }
    for k in e.keys.keys() {
        let allowed = k == "match" || k == "reason" || (k == "decdiv" && e.name == "round");
        if !allowed {
            return Err(at(&format!("unknown key '{k}'")));
        }
    }
    let reason = match e.keys.get("reason") {
        Some(Item::Str(s)) if !s.trim().is_empty() => s.trim().to_owned(),
        _ => return Err(at("a rule needs a non-empty reason")),
    };
    let patterns = match e.keys.get("match") {
        Some(Item::Str(s)) => vec![s.clone()],
        Some(Item::Arr(a)) => a
            .iter()
            .map(|i| match i {
                Item::Str(s) => Ok(s.clone()),
                _ => Err(at("match holds strings only")),
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(at("a rule needs match (a glob or an array of globs)")),
    };
    if patterns.is_empty() || patterns.iter().any(|p| p.trim().is_empty()) {
        return Err(at("empty match"));
    }
    let mut decimals = 0;
    if e.name == "round" {
        let Some(Item::Int(d)) = e.keys.get("decdiv") else {
            return Err(at("round needs decdiv (1, 10, 100, ...)"));
        };
        decimals = power_of_ten(*d).ok_or_else(|| at("decdiv must be 1, 10, 100, ... 10^9"))?;
    }
    Ok(Rule {
        kind: e.name,
        patterns,
        reason,
        decimals,
    })
}

fn power_of_ten(mut d: i64) -> Option<u32> {
    let mut n = 0;
    while d > 1 && d % 10 == 0 && n < 9 {
        d /= 10;
        n += 1;
    }
    (d == 1).then_some(n)
}

/// `*` (any run) and `?` (one character) glob, ASCII case-insensitive.
pub fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().map(|c| c.to_ascii_lowercase()).collect();
    let t: Vec<char> = text.chars().map(|c| c.to_ascii_lowercase()).collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob("Pda_*", "pda_SyncCommandLog"));
        assert!(glob("*Time", "OpenTime"));
        assert!(glob("tmp?rn", "tmpTrn"));
        assert!(!glob("tmp?rn", "tmpTrnInfo"));
        assert!(glob("*", ""));
    }

    #[test]
    fn column_patterns_name_tables_by_full_or_bare_name() {
        let r = Rule::new(
            "ignore_column",
            &["tmpTrn.Trn*", "dbo.Para.ParaStr", "WSID"],
            "x",
        );
        assert!(r.matches_column("dbo.tmpTrn", "TrnTime"));
        assert!(r.matches_column("dbo.Para", "ParaStr"));
        assert!(r.matches_column("dbo.Any", "wsid"));
        assert!(!r.matches_column("dbo.tmpInvoice", "TrnTime"));
    }

    #[test]
    fn decdiv_is_a_power_of_ten() {
        assert_eq!(power_of_ten(1), Some(0));
        assert_eq!(power_of_ten(100), Some(2));
        assert_eq!(power_of_ten(50), None);
        assert_eq!(power_of_ten(0), None);
    }
}
