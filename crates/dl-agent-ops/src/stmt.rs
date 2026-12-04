//! Registered statements: the `stmt` call kind (RT-2055 E1) and the type and name fixes
//! module SQL needs (E5).
//!
//! Module SQL is free text, multi-statement and sometimes dynamic. The engine never takes
//! text from the wire: a statement is registered in code with its database family, its
//! typed parameters and a sha256 pin of its text, and a transaction names it by id
//! ([`crate::exec::tx`]). A statement text is moved byte for byte; the pin proves it.
//!
//! E5 in this file: the `xml` and `datetime` parameter types, `sp_executesql` allowed inside
//! a registered text only (the floor stays for proc calls), dynamic database names
//! (`{Name}` placeholders, validated, bracketed, the only text ever interpolated) and
//! named variants of schema-adaptive statements.

use std::collections::BTreeMap;
use std::fmt;

use crate::ops::TARGET_DBS;

/// The SQL type of a statement parameter: the proc-call types of the manifest plus the two
/// module SQL needs (E5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StmtParamType {
    /// `bit`.
    Bit,
    /// `tinyint`.
    TinyInt,
    /// `smallint`.
    SmallInt,
    /// `int`.
    Int,
    /// `bigint`.
    BigInt,
    /// `decimal`, bound as exact text.
    Decimal,
    /// `varchar`.
    VarChar,
    /// `nvarchar`.
    NVarChar,
    /// `date`.
    Date,
    /// `datetime`, the type the .NET modules bound (E5). It travels as `datetime2` until
    /// dl-tds can send the legacy wire type; the pin records the declared type.
    DateTime,
    /// `datetime2`.
    DateTime2,
    /// `datetimeoffset`.
    DateTimeOffset,
    /// `varbinary`.
    VarBinary,
    /// `xml` (E5), bound as text that SQL Server converts.
    Xml,
}

impl StmtParamType {
    /// The SQL name (also the manifest spelling).
    pub fn name(self) -> &'static str {
        match self {
            StmtParamType::Bit => "bit",
            StmtParamType::TinyInt => "tinyint",
            StmtParamType::SmallInt => "smallint",
            StmtParamType::Int => "int",
            StmtParamType::BigInt => "bigint",
            StmtParamType::Decimal => "decimal",
            StmtParamType::VarChar => "varchar",
            StmtParamType::NVarChar => "nvarchar",
            StmtParamType::Date => "date",
            StmtParamType::DateTime => "datetime",
            StmtParamType::DateTime2 => "datetime2",
            StmtParamType::DateTimeOffset => "datetimeoffset",
            StmtParamType::VarBinary => "varbinary",
            StmtParamType::Xml => "xml",
        }
    }

    /// The type of a SQL name.
    pub fn parse(s: &str) -> Option<StmtParamType> {
        [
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
        ]
        .into_iter()
        .find(|t| t.name() == s)
    }
}

/// One typed parameter of a statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StmtParam {
    /// Name without `@`; also the key of its argument.
    pub name: String,
    /// The SQL type.
    pub typ: StmtParamType,
    /// Characters (varchar, nvarchar) or bytes (varbinary); `None` is max.
    pub size: Option<u32>,
    /// Whether null is accepted.
    pub nullable: bool,
}

impl StmtParam {
    /// A required parameter of max size.
    pub fn new(name: &str, typ: StmtParamType) -> StmtParam {
        StmtParam {
            name: name.to_owned(),
            typ,
            size: None,
            nullable: false,
        }
    }

    /// Sets the size.
    #[must_use]
    pub fn size(mut self, n: u32) -> StmtParam {
        self.size = Some(n);
        self
    }

    /// Accepts null.
    #[must_use]
    pub fn null(mut self) -> StmtParam {
        self.nullable = true;
        self
    }
}

/// What a statement hands back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultShape {
    /// No result set (a write).
    None,
    /// One or more result sets.
    Rows,
}

/// A registered statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stmt {
    /// The id a transaction names; `area.verb` style, no `#`.
    pub id: String,
    /// The schema-variant name of an adaptive builder, `None` for the only text.
    pub variant: Option<String>,
    /// The database family (the connection): one of `SMILE_FO`, `SMILE_POS`, `SMILE_BO`.
    pub family: String,
    /// Families the text also touches by three-part name in the same transaction (a
    /// PDA room charge touches POS and FO); informative and pinned, never a connection.
    pub cross_db: Vec<String>,
    /// The statement text, exactly as the module ran it.
    pub text: String,
    /// Dynamic database name placeholders the text carries as `{Name}`.
    pub dynamic_dbs: Vec<String>,
    /// Procedure name slots (RT-2055 R2): a site may name its own procedure (`sp_FetchFO`
    /// or `dbo.Site_Fetch`), so a text such as `EXEC {sp} @ID = @ID` carries the token
    /// `{sp}`, or `{}` for the slot named `""`. The name is validated as
    /// `^(\w+\.)?\w+$` and put in unbracketed, like the module did; it is the only other
    /// text ever interpolated.
    pub proc_slots: Vec<String>,
    /// The typed parameters in declaration order.
    pub params: Vec<StmtParam>,
    /// The result shape.
    pub shape: ResultShape,
    /// The text runs `sp_executesql` itself behind a probe (E5); only a pinned text may.
    pub allow_executesql: bool,
}

impl Stmt {
    /// A statement of one text on `family`.
    pub fn new(id: &str, family: &str, text: &str) -> Stmt {
        Stmt {
            id: id.to_owned(),
            variant: None,
            family: family.to_owned(),
            cross_db: Vec::new(),
            text: text.to_owned(),
            dynamic_dbs: Vec::new(),
            proc_slots: Vec::new(),
            params: Vec::new(),
            shape: ResultShape::Rows,
            allow_executesql: false,
        }
    }

    /// Adds a parameter.
    #[must_use]
    pub fn param(mut self, p: StmtParam) -> Stmt {
        self.params.push(p);
        self
    }

    /// Names the schema variant.
    #[must_use]
    pub fn variant(mut self, v: &str) -> Stmt {
        self.variant = Some(v.to_owned());
        self
    }

    /// Declares a cross-database write family.
    #[must_use]
    pub fn cross_db(mut self, family: &str) -> Stmt {
        self.cross_db.push(family.to_owned());
        self
    }

    /// Declares a dynamic database name placeholder (`{name}` in the text).
    #[must_use]
    pub fn dynamic_db(mut self, name: &str) -> Stmt {
        self.dynamic_dbs.push(name.to_owned());
        self
    }

    /// Declares a procedure name slot (`{slot}` in the text; `""` is the token `{}`).
    #[must_use]
    pub fn dynamic_proc(mut self, slot: &str) -> Stmt {
        self.proc_slots.push(slot.to_owned());
        self
    }

    /// Marks the statement as returning no rows.
    #[must_use]
    pub fn no_rows(mut self) -> Stmt {
        self.shape = ResultShape::None;
        self
    }

    /// Allows `sp_executesql` inside the (pinned) text.
    #[must_use]
    pub fn executesql(mut self) -> Stmt {
        self.allow_executesql = true;
        self
    }

    /// The registry key: `id` or `id#variant`.
    pub fn key(&self) -> String {
        key_of(&self.id, self.variant.as_deref())
    }

    /// The text as pinned: line endings normalised to `\n` and nothing else.
    pub fn pinned_text(&self) -> String {
        self.text.replace("\r\n", "\n")
    }

    /// Lower-case hex sha256 of [`Stmt::pinned_text`].
    pub fn sha256(&self) -> String {
        crate::sha256_hex(self.pinned_text().as_bytes())
    }

    /// One tab-separated pin line: key, family, cross_db, sha256, params
    /// (`name:type:size:nullable`). The pin file is these lines sorted.
    pub fn pin_line(&self) -> String {
        let params: Vec<String> = self
            .params
            .iter()
            .map(|p| {
                format!(
                    "{}:{}:{}:{}",
                    p.name,
                    p.typ.name(),
                    p.size.map_or("max".to_owned(), |n| n.to_string()),
                    u8::from(p.nullable)
                )
            })
            .collect();
        format!(
            "{}\t{}\t{}\t{}\t{}",
            self.key(),
            self.family,
            self.cross_db.join(","),
            self.sha256(),
            params.join(",")
        )
    }

    /// The text with every dynamic database name replaced by its validated, bracketed
    /// name. These names are the only text ever interpolated into a statement.
    ///
    /// # Errors
    /// A placeholder has no name, or a name is not `^[A-Za-z0-9_]+$`.
    pub fn render(&self, names: &BTreeMap<String, String>) -> Result<String, StmtError> {
        let mut text = self.text.clone();
        for ph in &self.dynamic_dbs {
            let name = names.get(ph).ok_or_else(|| {
                StmtError::new(&self.id, format!("no database name for {{{ph}}}"))
            })?;
            if !valid_db_name(name) {
                return Err(StmtError::new(
                    &self.id,
                    format!("database name for {{{ph}}} is not [A-Za-z0-9_]+"),
                ));
            }
            text = text.replace(&format!("{{{ph}}}"), &format!("[{name}]"));
        }
        for slot in &self.proc_slots {
            let name = names.get(slot).ok_or_else(|| {
                StmtError::new(&self.id, format!("no procedure name for {{{slot}}}"))
            })?;
            if !valid_proc_name(name) {
                return Err(StmtError::new(
                    &self.id,
                    format!("procedure name for {{{slot}}} is not name or schema.name"),
                ));
            }
            text = text.replace(&format!("{{{slot}}}"), name);
        }
        Ok(text)
    }

    /// Checks the statement; see [`StmtRegistry::add`].
    ///
    /// # Errors
    /// The first rule it breaks.
    pub fn validate(&self) -> Result<(), StmtError> {
        let bad = |m: String| Err(StmtError::new(&self.id, m));
        if !valid_id(&self.id) {
            return bad("id must match [A-Za-z0-9._-]{1,100}".into());
        }
        if self.variant.as_deref().is_some_and(|v| !valid_id(v)) {
            return bad("variant must match [A-Za-z0-9._-]{1,100}".into());
        }
        if !TARGET_DBS.contains(&self.family.as_str()) {
            return bad(format!(
                "family {} is not one of {TARGET_DBS:?}",
                self.family
            ));
        }
        if let Some(f) = self
            .cross_db
            .iter()
            .find(|f| !TARGET_DBS.contains(&f.as_str()) || **f == self.family)
        {
            return bad(format!("cross_db {f} must be another SMILE family"));
        }
        if self.text.trim().is_empty() || self.text.contains('\0') {
            return bad("text is empty or has a NUL".into());
        }
        let lower = self.text.to_ascii_lowercase();
        for banned in ["smlexecrssql", "cleardatabase", "sp_sqlexec"] {
            if lower.contains(banned) {
                return bad(format!("text uses {banned}"));
            }
        }
        if has_word_prefix(&lower, "xp_") {
            return bad("text uses an extended procedure (xp_)".into());
        }
        if lower.contains("sp_executesql") && !self.allow_executesql {
            return bad("text runs sp_executesql without allow_executesql".into());
        }
        let mut seen = Vec::new();
        for p in &self.params {
            if !valid_ident(&p.name) || seen.contains(&p.name.to_ascii_lowercase()) {
                return bad(format!("parameter {} is not a unique identifier", p.name));
            }
            seen.push(p.name.to_ascii_lowercase());
            if !lower.contains(&format!("@{}", p.name.to_ascii_lowercase())) {
                return bad(format!("parameter {} is not used by the text", p.name));
            }
        }
        for slot in &self.proc_slots {
            if !slot.is_empty() && !valid_ident(slot) {
                return bad("a procedure slot is not an identifier".into());
            }
            if !self.text.contains(&format!("{{{slot}}}")) {
                return bad(format!("procedure slot {{{slot}}} is not in the text"));
            }
        }
        let mut found = placeholders(&self.text);
        found.retain(|f| !self.proc_slots.contains(f));
        let mut declared = self.dynamic_dbs.clone();
        found.sort();
        declared.sort();
        found.dedup();
        declared.dedup();
        if found != declared {
            return bad(format!(
                "placeholders {found:?} in the text differ from dynamic_dbs {declared:?}"
            ));
        }
        if declared.iter().any(|d| !valid_ident(d)) {
            return bad("a dynamic database placeholder is not an identifier".into());
        }
        Ok(())
    }
}

pub(crate) fn key_of(id: &str, variant: Option<&str>) -> String {
    match variant {
        Some(v) => format!("{id}#{v}"),
        None => id.to_owned(),
    }
}

fn valid_id(s: &str) -> bool {
    (1..=100).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

fn valid_ident(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && !b[0].is_ascii_digit()
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// A database name the agent may put into a statement: `^[A-Za-z0-9_]+$`.
pub fn valid_db_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// A procedure name the agent may put into a statement: `name` or `schema.name`, ASCII word
/// characters only (`^(\w+\.)?\w+$`).
pub fn valid_proc_name(s: &str) -> bool {
    let word = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    match s.split_once('.') {
        Some((schema, rest)) => word(schema) && word(rest),
        None => word(s),
    }
}

fn has_word_prefix(lower: &str, prefix: &str) -> bool {
    lower.match_indices(prefix).any(|(i, _)| {
        i == 0
            || !lower.as_bytes()[i - 1].is_ascii_alphanumeric() && lower.as_bytes()[i - 1] != b'_'
    })
}

/// The `{Name}` placeholders of a text (identifier names only).
fn placeholders(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{'
            && let Some(end) = text[i + 1..].find('}')
        {
            let name = &text[i + 1..i + 1 + end];
            if valid_ident(name) {
                out.push(name.to_owned());
            }
            i += end + 2;
            continue;
        }
        i += 1;
    }
    out
}

/// A statement is not acceptable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StmtError {
    /// The statement id.
    pub id: String,
    /// What is wrong.
    pub message: String,
}

impl StmtError {
    pub(crate) fn new(id: &str, message: String) -> StmtError {
        StmtError {
            id: id.to_owned(),
            message,
        }
    }
}

impl fmt::Display for StmtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "statement {}: {}", self.id, self.message)
    }
}

impl std::error::Error for StmtError {}

/// The statements a module registered. Built in code at start-up; nothing is ever added
/// from a frame.
#[derive(Debug, Default, Clone)]
pub struct StmtRegistry {
    by_key: BTreeMap<String, Stmt>,
}

impl StmtRegistry {
    /// An empty registry.
    pub fn new() -> StmtRegistry {
        StmtRegistry::default()
    }

    /// Registers a statement.
    ///
    /// # Errors
    /// The statement breaks a rule of [`Stmt::validate`], or its key is taken.
    pub fn add(&mut self, s: Stmt) -> Result<(), StmtError> {
        s.validate()?;
        let key = s.key();
        if self.by_key.contains_key(&key) {
            return Err(StmtError::new(&s.id, format!("{key} is registered twice")));
        }
        self.by_key.insert(key, s);
        Ok(())
    }

    /// The statement `id` (its only text).
    pub fn get(&self, id: &str) -> Option<&Stmt> {
        self.by_key.get(id)
    }

    /// The named variant of a schema-adaptive statement.
    pub fn variant(&self, id: &str, variant: &str) -> Option<&Stmt> {
        self.by_key.get(&key_of(id, Some(variant)))
    }

    /// Every statement, sorted by key.
    pub fn iter(&self) -> impl Iterator<Item = &Stmt> {
        self.by_key.values()
    }

    /// How many statements are registered.
    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    /// Whether nothing is registered.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    /// The pin file: one [`Stmt::pin_line`] per statement, sorted, newline-terminated.
    pub fn pin_file(&self) -> String {
        let mut s = String::new();
        for st in self.iter() {
            s.push_str(&st.pin_line());
            s.push('\n');
        }
        s
    }
}

#[cfg(test)]
mod tests;
