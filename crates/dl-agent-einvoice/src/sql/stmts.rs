//! The statements of the einvoice module as registry statements (RT-2055 R2, ADR 0013).
//!
//! Every SQL text the module sends to SMILE_FO / SMILE_POS is a const here (or a `.sql`
//! asset): the legacy path and the registry path render the same text, so the sha256 pins of
//! `dl-agent-ops/pins/einvoice*.tsv` cover both. [`registry`] builds the [`StmtRegistry`] the
//! executor runs; `ops-registry.json` (`module_ops`) lists the same ops, and
//! `tests/registry_ops.rs` fails when the two drift.

use dl_agent_ops::stmt::{Stmt, StmtParam, StmtParamType as T, StmtRegistry};

/// `sp_ProbeFOSchema`-style probe: does the select procedure take `@Mode`.
pub(crate) const SPLIT_PROBE: &str =
    "SELECT COUNT(*) FROM sys.parameters WHERE object_id = OBJECT_ID(@sp) AND name = '@Mode'";
/// The select procedure call without a mode (a procedure that predates the pending split).
pub(crate) const SELECT_BASE: &str = "EXEC {sp} @Limit = @Limit, @CollectFrom = @CollectFrom";
/// What the split select procedure adds to [`SELECT_BASE`].
pub(crate) const SELECT_SPLIT_TAIL: &str =
    ", @Mode = @Mode, @ChangedFrom = @ChangedFrom, @After = @After";
/// `sp_FetchPOS`.
pub(crate) const FETCH_POS: &str = "EXEC {sp} @ID = @ID";
/// `sp_FetchFO` (its own text: the two sources are two pins).
pub(crate) const FETCH_FO: &str = "EXEC {sp} @ID = @ID";
/// `sp_MarkCollected`.
pub(crate) const MARK: &str =
    "EXEC {sp} @Source = @Source, @ID = @ID, @Ok = @Ok, @Message = @Message";
/// `sp_ApplyInvoiceWriteback` (the name slot is positional).
pub(crate) const WRITEBACK: &str = "EXEC {} @BillID = @p1, @BillType = @p2, @InvoiceNumber = @p3, @KyHieu = @p4, @MaCQT = @p5, @IssuedAt = @p6";
/// `sp_ListTrnTypes` and `sp_ProbeFOSchema` take no parameter.
pub(crate) const EXEC_NO_ARGS: &str = "EXEC {sp}";
/// Whether a procedure exists.
pub(crate) const PROC_EXISTS: &str =
    "SELECT CAST(CASE WHEN OBJECT_ID(@Name, 'P') IS NULL THEN 0 ELSE 1 END AS bit)";
/// The installed text of a procedure or function (drift check).
pub(crate) const PROC_DEFINITION: &str =
    "SELECT m.definition FROM sys.sql_modules m WHERE m.object_id = OBJECT_ID(@name)";

/// The two SMILE databases the module reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fam {
    Fo,
    Pos,
}

impl Fam {
    /// The database family of the connection.
    pub(crate) fn db(self) -> &'static str {
        match self {
            Fam::Fo => "SMILE_FO",
            Fam::Pos => "SMILE_POS",
        }
    }

    /// The family of a source name (`FO` | `POS`).
    pub(crate) fn of_source(source: &str) -> Fam {
        if source == "POS" { Fam::Pos } else { Fam::Fo }
    }
}

/// A statement of the module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Q {
    Pending,
    SplitProbe,
    Fetch,
    Mark,
    Writeback,
    TrnTypes,
    SchemaProbe,
    ItemNames,
    Window,
    Rights,
    Marks,
    BillMark,
    ProcExists,
    ProcDate,
    ProcDef,
    Version,
    Flags,
}

/// One parameter: name, type, size, nullable.
type P = (&'static str, T, Option<u32>, bool);

/// One row of the op table.
pub(crate) struct Def {
    pub q: Q,
    /// Op name on SMILE_FO, if it runs there.
    pub fo: Option<&'static str>,
    /// Op name on SMILE_POS, if it runs there.
    pub pos: Option<&'static str>,
    /// Variants of the text (`None`: the only text).
    pub variants: &'static [Option<&'static str>],
    pub write: bool,
}

/// The op table: 32 ops, 17 statements (two databases for most).
pub(crate) const DEFS: &[Def] = &[
    Def {
        q: Q::Pending,
        fo: Some("fo.folio.list.pendingInvoices"),
        pos: Some("pos.check.list.pendingInvoices"),
        variants: &[Some("legacy"), Some("split")],
        write: false,
    },
    Def {
        q: Q::SplitProbe,
        fo: Some("fo.hotel.get.selectProcParams"),
        pos: Some("pos.outlet.get.selectProcParams"),
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::Fetch,
        fo: Some("fo.folio.get.invoiceSource"),
        pos: Some("pos.check.get.invoiceSource"),
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::Mark,
        fo: Some("fo.folio.mark.invoiceCollected"),
        pos: Some("pos.check.mark.invoiceCollected"),
        variants: &[None],
        write: true,
    },
    Def {
        q: Q::Writeback,
        fo: Some("fo.folio.apply.invoiceWriteback"),
        pos: Some("pos.check.apply.invoiceWriteback"),
        variants: &[None],
        write: true,
    },
    Def {
        q: Q::TrnTypes,
        fo: Some("fo.transaction.list.invoiceTypes"),
        pos: None,
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::SchemaProbe,
        fo: Some("fo.hotel.get.invoiceSchema"),
        pos: None,
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::ItemNames,
        fo: None,
        pos: Some("pos.menu.list.checkItemNames"),
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::Window,
        fo: Some("fo.folio.list.invoiceWindow"),
        pos: Some("pos.check.list.invoiceWindow"),
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::Rights,
        fo: Some("fo.folio.get.writebackRights"),
        pos: Some("pos.check.get.writebackRights"),
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::Marks,
        fo: Some("fo.folio.get.writebackMarks"),
        pos: Some("pos.check.get.writebackMarks"),
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::BillMark,
        fo: Some("fo.folio.get.invoiceMark"),
        pos: Some("pos.check.get.invoiceMark"),
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::ProcExists,
        fo: Some("fo.hotel.get.procExists"),
        pos: Some("pos.outlet.get.procExists"),
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::ProcDate,
        fo: Some("fo.hotel.get.procDate"),
        pos: Some("pos.outlet.get.procDate"),
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::ProcDef,
        fo: Some("fo.hotel.get.procDefinition"),
        pos: None,
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::Version,
        fo: Some("fo.hotel.get.serverVersion"),
        pos: Some("pos.outlet.get.serverVersion"),
        variants: &[None],
        write: false,
    },
    Def {
        q: Q::Flags,
        fo: Some("fo.hotel.get.invoiceSchemaFlags"),
        pos: Some("pos.outlet.get.invoiceSchemaFlags"),
        variants: &[None],
        write: false,
    },
];

/// The provisioning ops: the MMEI_* install set of each database (E4).
pub(crate) const PROVISION: [(&str, Fam); 2] = [
    ("fo.folio.apply.collectorInstall", Fam::Fo),
    ("pos.check.apply.collectorInstall", Fam::Pos),
];

/// The extended property that marks an installed set.
pub(crate) fn marker_property(fam: Fam) -> &'static str {
    match fam {
        Fam::Fo => "dl.einvoice.collector.fo",
        Fam::Pos => "dl.einvoice.collector.pos",
    }
}

impl Def {
    /// The op name on `fam`.
    pub(crate) fn name(&self, fam: Fam) -> Option<&'static str> {
        match fam {
            Fam::Fo => self.fo,
            Fam::Pos => self.pos,
        }
    }
}

/// The definition of statement `q`.
pub(crate) fn def(q: Q) -> &'static Def {
    DEFS.iter()
        .find(|d| d.q == q)
        .expect("every statement has a row")
}

/// The op that runs `q` on `fam`.
pub(crate) fn op_name(q: Q, fam: Fam) -> Option<&'static str> {
    def(q).name(fam)
}

fn text(q: Q, variant: Option<&str>, fam: Fam) -> String {
    match (q, variant) {
        (Q::Pending, Some("legacy")) => SELECT_BASE.to_owned(),
        (Q::Pending, _) => format!("{SELECT_BASE}{SELECT_SPLIT_TAIL}"),
        (Q::SplitProbe, _) => SPLIT_PROBE.to_owned(),
        (Q::Fetch, _) if fam == Fam::Pos => FETCH_POS.to_owned(),
        (Q::Fetch, _) => FETCH_FO.to_owned(),
        (Q::Mark, _) => MARK.to_owned(),
        (Q::Writeback, _) => WRITEBACK.to_owned(),
        (Q::TrnTypes | Q::SchemaProbe, _) => EXEC_NO_ARGS.to_owned(),
        (Q::ItemNames, _) => crate::pos_names::ITEM_NAMES_QUERY.to_owned(),
        (Q::Window, _) => super::probe::window_text(fam).to_owned(),
        (Q::Rights, _) => super::probe::WRITEBACK_RIGHTS.to_owned(),
        (Q::Marks, _) => super::probe::WRITEBACK_MARKS.to_owned(),
        (Q::BillMark, _) => super::probe::BILL_MARK.to_owned(),
        (Q::ProcExists, _) => PROC_EXISTS.to_owned(),
        (Q::ProcDate, _) => super::probe::PROC_DATE.to_owned(),
        (Q::ProcDef, _) => PROC_DEFINITION.to_owned(),
        (Q::Version, _) => crate::legacy::VERSION_SQL.to_owned(),
        (Q::Flags, _) => crate::install::PROBE_SQL.to_owned(),
    }
}

fn params(q: Q, variant: Option<&str>) -> Vec<P> {
    match (q, variant) {
        (Q::Pending, Some("legacy")) => vec![
            ("Limit", T::BigInt, None, false),
            ("CollectFrom", T::DateTimeOffset, None, true),
        ],
        (Q::Pending, _) => vec![
            ("Limit", T::BigInt, None, false),
            ("CollectFrom", T::DateTimeOffset, None, true),
            ("Mode", T::TinyInt, None, false),
            ("ChangedFrom", T::DateTimeOffset, None, true),
            ("After", T::NVarChar, None, true),
        ],
        (Q::SplitProbe, _) => vec![("sp", T::NVarChar, None, false)],
        (Q::Fetch, _) => vec![("ID", T::NVarChar, None, false)],
        (Q::Mark, _) => vec![
            ("Source", T::NVarChar, None, false),
            ("ID", T::NVarChar, None, false),
            ("Ok", T::Bit, None, false),
            ("Message", T::NVarChar, None, false),
        ],
        (Q::Writeback, _) => vec![
            ("p1", T::NVarChar, None, false),
            ("p2", T::NVarChar, None, false),
            ("p3", T::NVarChar, None, false),
            ("p4", T::NVarChar, None, false),
            ("p5", T::NVarChar, None, false),
            ("p6", T::DateTimeOffset, None, true),
        ],
        (Q::TrnTypes | Q::SchemaProbe | Q::Version | Q::Flags, _) => Vec::new(),
        (Q::ItemNames, _) => vec![("CheckNo", T::BigInt, None, false)],
        (Q::Window, _) => vec![
            ("From", T::DateTime2, None, false),
            ("To", T::DateTime2, None, false),
            ("Limit", T::BigInt, None, false),
        ],
        (Q::Rights, _) => vec![("Sp", T::NVarChar, None, false)],
        (Q::Marks, _) => vec![("Source", T::NVarChar, None, false)],
        (Q::BillMark, _) => vec![
            ("Source", T::NVarChar, None, false),
            ("ID", T::NVarChar, None, false),
        ],
        (Q::ProcExists | Q::ProcDate, _) => vec![("Name", T::NVarChar, None, false)],
        (Q::ProcDef, _) => vec![("name", T::NVarChar, None, false)],
    }
}

/// The procedure name slot of a statement text, if it has one.
fn slot(q: Q) -> Option<&'static str> {
    match q {
        Q::Pending | Q::Fetch | Q::Mark | Q::TrnTypes | Q::SchemaProbe => Some("sp"),
        Q::Writeback => Some(""),
        _ => None,
    }
}

/// The slot name a call passes for `q` (`""` is the positional `{}`).
pub(crate) fn proc_slot(q: Q) -> Option<&'static str> {
    slot(q)
}

/// Builds the statement registry of the module.
///
/// # Panics
/// A table row breaks a rule of the registry (a programming error that the tests catch).
pub(crate) fn registry() -> StmtRegistry {
    let mut reg = StmtRegistry::new();
    for d in DEFS {
        for fam in [Fam::Fo, Fam::Pos] {
            let Some(name) = d.name(fam) else { continue };
            for v in d.variants {
                let mut st = Stmt::new(name, fam.db(), &text(d.q, *v, fam));
                if let Some(v) = v {
                    st = st.variant(v);
                }
                for (n, t, size, null) in params(d.q, *v) {
                    let mut p = StmtParam::new(n, t);
                    if let Some(s) = size {
                        p = p.size(s);
                    }
                    if null {
                        p = p.null();
                    }
                    st = st.param(p);
                }
                if let Some(s) = slot(d.q) {
                    st = st.dynamic_proc(s);
                }
                if d.write {
                    st = st.no_rows();
                }
                if d.q == Q::ItemNames {
                    st = st.executesql();
                }
                reg.add(st).expect("the einvoice statements are valid");
            }
        }
    }
    reg
}
